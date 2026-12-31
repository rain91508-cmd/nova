//! UVM-style verification environment for `PL2CacheCL` (ratchet-verify).
//!
//! Methodology: hw-dev `impl-verify` (spec is behavior truth; expected
//! values derive from `docs/spec/block/PL2_Block_Spec.md`) + Ratchet
//! `ratchet-uvm-verify` skill (agents with sequencer/driver, tap
//! monitors -> analysis ports, tagged scoreboards, reference model,
//! functional coverage, constrained-random sequences, a reactive
//! memory-peer sequence, seed regression with coverage merge).
//!
//! Scope is the legacy interface actually present in the DUT
//! (L1D load/store, CacheCtrl, refill push, flat memory port). The
//! paired lookup/resolve lanes, inclusive-peer snoops, MMU/prefetch
//! service and the CHI-E.b RN-F of the target spec are not in this
//! DUT; the test plan record maps those clauses as unmatched (queue
//! PL2-1..PL2-6). Tests named `spec_*` assert the spec text where the
//! legacy DUT is expected to diverge; they are kept red as defect
//! evidence and reconciled in
//! `docs/records/verification_2026-12-29-l1d-pl2-uvm.md`.
//!
//! Gap-closure V1+V2+V3 (plan
//! `docs/plans/2026-12-29-dcache-gap-closure-plan.md`): orthogonal
//! coverage axes (access x memclass x outcome NCross, access x excl,
//! access x form; the legacy access x class cross is kept only as a
//! labeled legacy view -- its `store x excl` / `store x bankmap`
//! ignores are legacy-port limits, not spec-illegal combinations),
//! monitor-event transition bins, monitor-observed outcome sampling
//! (stimulus registers request metadata, monitors sample the
//! observed response), spec-probe bins, an evicting/concurrent/
//! fault-injecting random model behind a reactive memory responder,
//! sink stalls on every port, reset/config/default-geometry tests,
//! exactly-once counters and a comparator memory-request scoreboard
//! with writeback-payload checking. Known limits: drain writes have
//! no response, so their form/outcome sample is stimulus-side after
//! a peek check; payload stability under stall is checked at
//! acceptance (exact payload, exactly once) because the held
//! ready/valid payload is not tap-observable. The type default
//! geometry is the spec 1 MiB (see geometry smoke).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use nova::cl::pl2_cache::{bind_pl2_service_sink, PL2CacheCL, PL2ServiceSinkCL};
use nova::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, DcacheBankByte, L1DPL2LoadReq, L1DPL2LoadResp,
    L1DPL2StoreReq, L1DPL2StoreResp, PL2MemReq, PL2MemResp, PL2RefillPush, CACHE_LINE_ZERO,
    CBO_CLEAN, CBO_FLUSH, CBO_INVAL, CBO_NONE, CBO_ZERO, DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO,
    MEM_TYPE_CACHEABLE, MEM_TYPE_IO, MEM_TYPE_NC,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, ExternalId, PendingBatch, Sim, TapReceiver};
use ratchet_verify::prelude::*;

// 4 sets x 2 ways, 4 MSHRs, 4 waiters/MSHR, 4 WBs, 2 NC slots,
// 4-deep push queue, 2 read ports, L2_LAT=4, 16 response tokens:
// small geometry so waiter/token/MSHR corners are reachable (same
// geometry as tests/pl2_cache.rs).
type Dut = PL2CacheCL<4, 2, 4, 4, 4, 2, 4, 2, 4, 16, 2, 2, 1, 1, 1>;

macro_rules! sink {
    ($name:ident, $msg:ty) => {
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
sink!(LoadRespSink, L1DPL2LoadResp);
sink!(StoreRespSink, L1DPL2StoreResp);
sink!(PushSink, PL2RefillPush);
sink!(MemReqSink, PL2MemReq);
sink!(AckSink, CacheCtrlAck);

// ---------------------------------------------------------------- coverage
const OP_BINS: &[&str] = &[
    "load_miss", "load_hit", "load_coalesce", "load_bankmap", "load_nc", "load_io",
    "load_excl", "push_refill", "push_refresh", "store_drain_partial", "store_drain_full",
    "store_scalar_miss", "store_scalar_hit", "store_zero", "store_nc", "cbo_clean",
    "cbo_flush", "cbo_inval", "ctrl_ack", "wb_dirty_victim", "wb_maint", "fill_fault",
    "nc_exact_scattered", "nc_exact_span", "nc_fault_before_issue", "zero_byte",
    "waiter_full", "token_full", "mem_id_wrap", "maint_mshr_serialize", "peek_fresh",
    // V1 spec-probe bins (formerly binless spec_* scenarios).
    "partial_zero_span", "dirty_inval_flush", "nc_maint_fault", "victim_invalid_way",
    "excl_verdict_observed",
    // V2 random-breadth / stall bins.
    "nc_peer_fault", "unaligned_access", "concurrent_nc_overlap", "sink_stall_ports",
    "evicting_random", "wb_payload_checked",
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
    access: Coverpoint<String>,
    /// Legacy conflated axis (cacheable/nc/excl/bankmap mixes
    /// memclass, exclusive and form). Kept for continuity; the
    /// orthogonal axes below are the closure truth.
    class: Coverpoint<String>,
    cross: Cross<String, String>,
    memclass: Coverpoint<String>,
    excl_axis: Coverpoint<String>,
    form: Coverpoint<String>,
    outcome: Coverpoint<String>,
    /// access x memclass x outcome, all 12 combinations legal.
    ncross: NCross,
    cross_excl: Cross<String, String>,
    cross_form: Cross<String, String>,
    /// Monitor-event transitions (mem_req/resp/push/ack taps).
    trans: Transitions,
}
impl Coverage {
    fn new() -> Self {
        let op = cov("pl2_op", OP_BINS)
            .illegal("fault_data_nonzero", |v: &String| v == "fault_data_nonzero")
            .illegal("nc_widened", |v: &String| v == "nc_widened");
        let access = cov("pl2_access", &["load", "store"]);
        let class = cov("pl2_class", &["cacheable", "nc", "excl", "bankmap"]);
        let cross = Cross::new("pl2_access_x_class_legacy", &access, &class)
            // Legacy-port limits, NOT spec-illegal: no bank-mapped or
            // exclusive store form exists on the legacy PL2 store
            // port (no beat_data/bank_map/excl fields).
            .ignore("store", "bankmap")
            .ignore("store", "excl");
        let memclass = cov("pl2_memclass", &["cacheable", "nc", "io"]);
        let excl_axis = cov("pl2_excl", &["plain", "excl"]);
        let form = cov("pl2_form", &["scalar", "bankmap", "drain", "zero", "cbo"]);
        let outcome = cov("pl2_outcome", &["ok", "fault"]);
        let ncross = NCross::new("pl2_access_x_memclass_x_outcome")
            .axis("access", &["load", "store"])
            .axis("memclass", &["cacheable", "nc", "io"])
            .axis("outcome", &["ok", "fault"]);
        let cross_excl = Cross::new("pl2_access_x_excl", &access, &excl_axis)
            .ignore("store", "excl"); // legacy port limit, see above
        let cross_form = Cross::new("pl2_access_x_form", &access, &form)
            // Legacy port limits: drain/ZERO/CBO forms exist only on
            // the store/command side, bankmap only on loads.
            .ignore("load", "drain")
            .ignore("load", "zero")
            .ignore("load", "cbo")
            .ignore("store", "bankmap");
        let trans = Transitions::new(
            "pl2_monitor_events",
            &["mem_read", "mem_write", "load_ok", "load_fault",
              "store_ok", "store_fault", "push", "ack"],
        )
        .transition("mem_read", "load_ok")     // fill completes a load
        .transition("mem_read", "load_fault")  // fill/NC fault to load
        .transition("load_fault", "mem_read")  // retry after fault
        .transition("mem_read", "store_ok")    // fill completes a store
        .transition("mem_read", "store_fault") // fill fault to store
        .transition("mem_write", "ack")        // maint ack after WB
        .transition("mem_write", "load_ok")    // victim WB, then resp
        .transition("ack", "mem_read")         // post-maint miss
        .transition("load_ok", "load_ok")      // hit/NC sequence
        .transition("load_ok", "push")         // resp then refill push
        .transition("push", "load_ok")         // push then next resp
        .transition("store_ok", "mem_read")    // store then fill
        .transition("ack", "load_ok");         // maint then hit resp
        Coverage {
            op, access, class, cross, memclass, excl_axis, form, outcome,
            ncross, cross_excl, cross_form, trans,
        }
    }
    fn sample_op(&mut self, label: &str) -> Result<(), String> {
        self.op.sample(&label.to_string()).map(|_| ())
    }
    fn sample_access(&mut self, access: &str, class: &str) {
        let _ = self.access.sample(&access.to_string());
        let _ = self.class.sample(&class.to_string());
        self.cross.sample_labels(access, class);
    }
    /// Orthogonal sample, taken by a monitor from the observed
    /// response (metadata registered at stimulus time).
    fn sample_txn(&mut self, access: &str, memclass: &str, excl: &str,
                  form: &str, outcome: &str) {
        let _ = self.access.sample(&access.to_string());
        let _ = self.memclass.sample(&memclass.to_string());
        let _ = self.excl_axis.sample(&excl.to_string());
        let _ = self.form.sample(&form.to_string());
        let _ = self.outcome.sample(&outcome.to_string());
        let _ = self.ncross.sample_labels(&[access, memclass, outcome]);
        self.cross_excl.sample_labels(access, excl);
        self.cross_form.sample_labels(access, form);
    }
    fn sample_event(&mut self, label: &str) {
        let _ = self.trans.sample_label(label);
    }
    fn unhit(&self) -> Vec<String> {
        let mut u: Vec<String> = self.op.unhit_labels()
            .into_iter().map(|l| format!("op:{l}")).collect();
        for (name, cp) in [("access", &self.access), ("memclass", &self.memclass),
                           ("excl", &self.excl_axis), ("form", &self.form),
                           ("outcome", &self.outcome)] {
            u.extend(cp.unhit_labels().into_iter().map(|l| format!("{name}:{l}")));
        }
        if self.cross.percent() < 100.0 {
            u.push(format!("legacy_cross {:.1}%", self.cross.percent()));
        }
        u.extend(self.ncross.unhit_labels().into_iter()
            .map(|l| format!("ncross:{l}")));
        if self.cross_excl.percent() < 100.0 {
            u.push(format!("cross_excl {:.1}%", self.cross_excl.percent()));
        }
        if self.cross_form.percent() < 100.0 {
            u.push(format!("cross_form {:.1}%", self.cross_form.percent()));
        }
        u.extend(self.trans.unhit_labels().into_iter()
            .map(|l| format!("trans:{l}")));
        u
    }
    /// Direct merge (closure test uses serialized merge for
    /// op/NCross/Transitions; this remains for caller-owned merge).
    #[allow(dead_code)]
    fn merge(&mut self, other: &Coverage) {
        self.op.merge(&other.op).expect("op merge");
        self.access.merge(&other.access).expect("access merge");
        self.class.merge(&other.class).expect("class merge");
        self.cross.merge(&other.cross).expect("cross merge");
        self.memclass.merge(&other.memclass).expect("memclass merge");
        self.excl_axis.merge(&other.excl_axis).expect("excl merge");
        self.form.merge(&other.form).expect("form merge");
        self.outcome.merge(&other.outcome).expect("outcome merge");
        self.ncross.merge(&other.ncross).expect("ncross merge");
        self.cross_excl.merge(&other.cross_excl).expect("cross_excl merge");
        self.cross_form.merge(&other.cross_form).expect("cross_form merge");
        self.trans.merge(&other.trans).expect("trans merge");
    }
    fn report_lines(&self) -> Vec<String> {
        vec![
            self.op.report_line(),
            self.access.report_line(),
            self.memclass.report_line(),
            self.excl_axis.report_line(),
            self.form.report_line(),
            self.outcome.report_line(),
            self.cross.report_line(),
            self.ncross.report_line(),
            self.cross_excl.report_line(),
            self.cross_form.report_line(),
            self.trans.report_line(),
        ]
    }
}

// ---------------------------------------------------------------- shared state
type LoadKey = (usize, bool);
type LoadVal = (u64, u16, bool, [u8; 16]);

/// Memory-request scoreboard item: (paddr, is_write, size,
/// memory_type, expected payload). Payload `Some` is checked
/// byte-exact over `size` bytes (writeback payload checking).
type MemExp = (u64, bool, u8, u8, Option<CacheLineBytes>);

struct Shared {
    load_board: RefCell<TaggedScoreboard<LoadKey, LoadVal>>,
    store_board: RefCell<TaggedScoreboard<LoadKey, u16>>,
    /// Tagged by line: concurrent pushes for different lines have no
    /// spec order; per-line FIFO is preserved.
    push_board: RefCell<TaggedScoreboard<u64, CacheLineBytes>>,
    ack_board: RefCell<Scoreboard<u16>>,
    mem_board: RefCell<CmpScoreboard<MemExp>>,
    /// Enabled only in scenarios that register every expected
    /// memory request (directed orthogonal/WB scenario).
    mem_board_on: Cell<bool>,
    /// Request metadata for monitor-observed orthogonal sampling:
    /// (is_load, idx, is_frag1) -> (access, memclass, excl, form).
    /// CacheCtrl acks register as (false, tag, false, cbo form).
    meta: RefCell<HashMap<(bool, usize, bool),
        (&'static str, &'static str, &'static str, &'static str)>>,
    /// Peer fault injection: exact paddr or line addr match.
    peer_fault_addrs: RefCell<HashSet<u64>>,
    peer_responded: Cell<usize>,
    peer_fifo: RefCell<Option<TlmFifo<PL2MemReq>>>,
    mem_outstanding: Cell<i64>,
    mem_max_outstanding: Cell<i64>,
    coverage: RefCell<Coverage>,
    load_resp: RefCell<Vec<L1DPL2LoadResp>>,
    store_resp: RefCell<Vec<L1DPL2StoreResp>>,
    push: RefCell<Vec<PL2RefillPush>>,
    mem_req: RefCell<Vec<PL2MemReq>>,
    ack: RefCell<Vec<CacheCtrlAck>>,
    /// Byte-addressed memory model behind the flat memory port.
    mem: RefCell<HashMap<u64, u8>>,
    /// Reactive memory peer enable (random runs); directed runs
    /// respond manually so fault/ordering corners stay deterministic.
    peer_auto: Cell<bool>,
    require_closure: Cell<bool>,
}
impl Shared {
    fn new(peer_auto: bool) -> Rc<Self> {
        Rc::new(Shared {
            load_board: RefCell::new(TaggedScoreboard::new("pl2_load_resp")),
            store_board: RefCell::new(TaggedScoreboard::new("pl2_store_resp")),
            push_board: RefCell::new(TaggedScoreboard::new("pl2_refill_push")),
            ack_board: RefCell::new(Scoreboard::new("pl2_ctrl_ack")),
            mem_board: RefCell::new(
                CmpScoreboard::new("pl2_mem_req", |e: &MemExp, a: &MemExp| {
                    if e.0 != a.0 || e.1 != a.1 || e.2 != a.2 || e.3 != a.3 {
                        return Err(format!(
                            "mem req exp paddr={:#x} wr={} size={} type={}                              got paddr={:#x} wr={} size={} type={}",
                            e.0, e.1, e.2, e.3, a.0, a.1, a.2, a.3));
                    }
                    if let (Some(exp), Some(act)) = (&e.4, &a.4) {
                        let n = (e.2 as usize).min(64);
                        if exp[..n] != act[..n] {
                            return Err(format!(
                                "mem req payload mismatch paddr={:#x} size={}",
                                e.0, e.2));
                        }
                    }
                    Ok(())
                }).with_timeout_cycles(2_000)),
            mem_board_on: Cell::new(false),
            meta: RefCell::new(HashMap::new()),
            peer_fault_addrs: RefCell::new(HashSet::new()),
            peer_responded: Cell::new(0),
            peer_fifo: RefCell::new(None),
            mem_outstanding: Cell::new(0),
            mem_max_outstanding: Cell::new(0),
            coverage: RefCell::new(Coverage::new()),
            load_resp: RefCell::new(Vec::new()),
            store_resp: RefCell::new(Vec::new()),
            push: RefCell::new(Vec::new()),
            mem_req: RefCell::new(Vec::new()),
            ack: RefCell::new(Vec::new()),
            mem: RefCell::new(HashMap::new()),
            peer_auto: Cell::new(peer_auto),
            require_closure: Cell::new(false),
        })
    }
    fn op(&self, label: &str) {
        let _ = self.coverage.borrow_mut().sample_op(label);
    }
    fn access(&self, access: &str, class: &str) {
        self.coverage.borrow_mut().sample_access(access, class);
    }
    fn event(&self, label: &str) {
        self.coverage.borrow_mut().sample_event(label);
    }
    /// Monitor-observed orthogonal sample for a response.
    fn observe_resp(&self, is_load: bool, idx: usize, is_frag1: bool, fault: u16) {
        if let Some((access, memclass, excl, form)) =
            self.meta.borrow_mut().remove(&(is_load, idx, is_frag1))
        {
            self.coverage.borrow_mut().sample_txn(
                access, memclass, excl, form,
                if fault == 0 { "ok" } else { "fault" });
        }
    }
    fn mem_byte(&self, addr: u64) -> u8 {
        self.mem.borrow().get(&addr).copied().unwrap_or_else(|| default_byte(addr))
    }
    fn mem_line(&self, la: u64) -> CacheLineBytes {
        let mut b = CACHE_LINE_ZERO;
        for i in 0..64 {
            b[i] = self.mem_byte(la + i as u64);
        }
        b
    }
    fn mem_write(&self, addr: u64, data: &[u8]) {
        let mut m = self.mem.borrow_mut();
        for (i, b) in data.iter().enumerate() {
            m.insert(addr + i as u64, *b);
        }
    }
}

fn default_byte(addr: u64) -> u8 {
    ((addr >> 6) as u8).wrapping_mul(37).wrapping_add((addr & 63) as u8)
}
fn line_seed(line: u64) -> CacheLineBytes {
    let mut b = CACHE_LINE_ZERO;
    for i in 0..64 {
        b[i] = default_byte(line + i as u64);
    }
    b
}
fn extract(line: &CacheLineBytes, off: usize, size: usize) -> u64 {
    let mut out = 0u64;
    for i in 0..size.min(8) {
        if off + i < 64 {
            out |= (line[off + i] as u64) << (i * 8);
        }
    }
    out
}
fn overlay(base: &CacheLineBytes, over: &CacheLineBytes, mask: u64) -> CacheLineBytes {
    let mut out = *base;
    for i in 0..64 {
        if (mask >> i) & 1 != 0 {
            out[i] = over[i];
        }
    }
    out
}
fn beat_of(line: &CacheLineBytes, bm: &[DcacheBankByte; 16]) -> [u8; 16] {
    let mut out = DCACHE_BEAT_ZERO;
    for n in 0..16 {
        if bm[n].present {
            let off = n + 16 * bm[n].bankaddr as usize;
            if off < 64 {
                out[n] = line[off];
            }
        }
    }
    out
}
fn bank_map(spec: &[(usize, u8)]) -> [DcacheBankByte; 16] {
    let mut bm = DCACHE_BANK_MAP_EMPTY;
    for &(n, bankaddr) in spec {
        bm[n] = DcacheBankByte { present: true, bankaddr };
    }
    bm
}

#[derive(Clone)]
struct Handles {
    shared: Rc<Shared>,
    load_seqr: Sequencer<L1DPL2LoadReq, ()>,
    store_seqr: Sequencer<L1DPL2StoreReq, ()>,
    ctrl_seqr: Sequencer<CacheCtrlCmd, ()>,
    mem_resp_seqr: Sequencer<PL2MemResp, ()>,
    load_resp_sink: CompHandle<LoadRespSink>,
    store_resp_sink: CompHandle<StoreRespSink>,
    push_sink: CompHandle<PushSink>,
    mem_req_sink: CompHandle<MemReqSink>,
    ack_sink: CompHandle<AckSink>,
    mem_resp_ext: ExternalId,
    mem_resp_caller: Caller<PL2MemResp, ()>,
    dut: CompHandle<Dut>,
}
type Scenario = fn(Ctx, Handles) -> Pin<Box<dyn Future<Output = ()>>>;

struct Agent<Req: Clone + 'static> {
    name: &'static str,
    ext: ExternalId,
    caller: Caller<Req, ()>,
    seqr: Sequencer<Req, ()>,
}
impl<Req: Clone + 'static> Component for Agent<Req> {
    fn run(&mut self, ctx: &Ctx) {
        let _mode = AgentMode::from_knob(ctx, "agent_mode");
        spawn_ready_valid_driver(ctx, self.name, self.ext, self.caller.clone(),
            self.seqr.port(), |_, _| ());
    }
}
struct BoxedComponent(Box<dyn Component>);
impl Component for BoxedComponent {
    fn build(&mut self, ctx: &Ctx, children: &mut Children) { self.0.build(ctx, children) }
    fn connect(&mut self, ctx: &Ctx) { self.0.connect(ctx) }
    fn runtime_phase(&mut self, ctx: &Ctx, phase: RuntimePhase) { self.0.runtime_phase(ctx, phase) }
    fn run(&mut self, ctx: &Ctx) { self.0.run(ctx) }
    fn extract(&mut self, ctx: &Ctx) { self.0.extract(ctx) }
    fn check(&mut self, ctx: &Ctx) { self.0.check(ctx) }
    fn report(&mut self, ctx: &Ctx) { self.0.report(ctx) }
}

struct Taps {
    load_resp: Option<TapReceiver<L1DPL2LoadResp, ()>>,
    store_resp: Option<TapReceiver<L1DPL2StoreResp, ()>>,
    push: Option<TapReceiver<PL2RefillPush, ()>>,
    mem_req: Option<TapReceiver<PL2MemReq, ()>>,
    ack: Option<TapReceiver<CacheCtrlAck, ()>>,
}

struct Env {
    agents: Vec<Box<dyn Component>>,
    taps: Taps,
    handles: Handles,
    scenario: Scenario,
}
impl Component for Env {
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
                spawn_tap_monitor(ctx, $name, $tap.take().expect("tap once"), ap, |ev| Some(ev.args));
            }};
        }
        let mem_fifo = TlmFifo::<PL2MemReq>::new("mem_req_fifo");
        *shared.peer_fifo.borrow_mut() = Some(mem_fifo.clone());
        monitor!(self.taps.load_resp, "mon_load_resp", L1DPL2LoadResp,
            |sh: &Rc<Shared>, c: &Ctx, m: &L1DPL2LoadResp| {
                sh.event(if m.fault == 0 { "load_ok" } else { "load_fault" });
                sh.observe_resp(true, m.idx, m.is_frag1, m.fault);
                if m.exok {
                    // F6 bin: a monitor-granted verdict observed on
                    // the response (the no-grant case is the spec
                    // probe, which expects exok=0).
                    sh.op("excl_verdict_observed");
                }
                if m.fault != 0 && (m.data != 0 || m.beat_data != DCACHE_BEAT_ZERO) {
                    if let Err(label) = sh.coverage.borrow_mut().sample_op("fault_data_nonzero") {
                        c.error(format!("illegal coverage bin {label}: fault resp idx {}", m.idx));
                    }
                }
                sh.load_board.borrow_mut().write_actual(c, (m.idx, m.is_frag1),
                    (m.data, m.fault, m.exok, m.beat_data));
                sh.load_resp.borrow_mut().push(*m);
            });
        monitor!(self.taps.store_resp, "mon_store_resp", L1DPL2StoreResp,
            |sh: &Rc<Shared>, c: &Ctx, m: &L1DPL2StoreResp| {
                sh.event(if m.fault == 0 { "store_ok" } else { "store_fault" });
                sh.observe_resp(false, m.idx, m.is_frag1, m.fault);
                sh.store_board.borrow_mut().write_actual(c, (m.idx, m.is_frag1), m.fault);
                sh.store_resp.borrow_mut().push(*m);
            });
        monitor!(self.taps.push, "mon_push", PL2RefillPush,
            |sh: &Rc<Shared>, c: &Ctx, m: &PL2RefillPush| {
                sh.event("push");
                sh.push_board.borrow_mut().write_actual(c, m.line_addr, m.line_data);
                sh.push.borrow_mut().push(*m);
            });
        monitor!(self.taps.mem_req, "mon_mem_req", PL2MemReq,
            |sh: &Rc<Shared>, c: &Ctx, m: &PL2MemReq| {
                sh.event(if m.is_write { "mem_write" } else { "mem_read" });
                let out = sh.mem_outstanding.get() + 1;
                sh.mem_outstanding.set(out);
                if out > sh.mem_max_outstanding.get() {
                    sh.mem_max_outstanding.set(out);
                }
                if sh.mem_board_on.get() {
                    sh.mem_board.borrow_mut().write_actual(c,
                        (m.paddr, m.is_write, m.size, m.memory_type, Some(m.data)));
                }
                if let Some(fifo) = sh.peer_fifo.borrow().as_ref() {
                    let _ = fifo.try_put(*m);
                }
                // Illegal bin: spec 6.1, an NC/device transfer is exact,
                // never widened to a line.
                if m.memory_type != MEM_TYPE_CACHEABLE && m.size >= 64 {
                    if let Err(label) = sh.coverage.borrow_mut().sample_op("nc_widened") {
                        c.error(format!("illegal coverage bin {label}: mem req {:#x} size {} type {}",
                            m.paddr, m.size, m.memory_type));
                    }
                }
                sh.mem_req.borrow_mut().push(*m);
            });
        monitor!(self.taps.ack, "mon_ack", CacheCtrlAck,
            |sh: &Rc<Shared>, c: &Ctx, m: &CacheCtrlAck| {
                sh.event("ack");
                sh.observe_resp(false, m.tag as usize, false, 0);
                sh.op("ctrl_ack");
                sh.ack_board.borrow_mut().write_actual(c, m.tag);
                sh.ack.borrow_mut().push(*m);
            });

        // Reactive memory peer (no objection): spawn_reactive_responder
        // consumes monitor-observed memory requests from the FIFO with
        // a seeded delay pattern, answers from the byte model, and
        // injects faults for addresses in peer_fault_addrs (exact or
        // line match). Writes land in the model at response time only
        // on success. Responses are in request order (single
        // responder); concurrency is observed at the DUT slots.
        if shared.peer_auto.get() {
            let sh = shared.clone();
            spawn_reactive_responder(
                ctx,
                "mem_peer",
                self.handles.mem_resp_ext,
                mem_fifo.clone(),
                self.handles.mem_resp_caller.clone(),
                DelayPattern::range(2, 5),
                move |req: &PL2MemReq| {
                    sh.mem_outstanding.set(sh.mem_outstanding.get() - 1);
                    sh.peer_responded.set(sh.peer_responded.get() + 1);
                    let error = {
                        let faults = sh.peer_fault_addrs.borrow();
                        faults.contains(&req.paddr)
                            || faults.contains(&(req.paddr & !63))
                    };
                    let data = if error {
                        CACHE_LINE_ZERO
                    } else if req.is_write {
                        sh.mem_write(req.paddr,
                            &req.data[..(req.size as usize).min(64)]);
                        CACHE_LINE_ZERO
                    } else if req.size >= 64 {
                        sh.mem_line(req.paddr & !63)
                    } else {
                        let mut d = CACHE_LINE_ZERO;
                        for i in 0..(req.size as usize).min(64) {
                            d[i] = sh.mem_byte(req.paddr + i as u64);
                        }
                        d
                    };
                    // The peer is the system monitor endpoint
                    // (6.3): it grants an exclusive registration /
                    // intact SC; PL2 only relays the verdict.
                    PL2MemResp { id: req.id, data, error,
                        exok: req.excl && !error }
                },
            );
        }

        let _ops = ctx.knob_u64("ops", 100);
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
        sh.load_board.borrow_mut().check(ctx);
        sh.store_board.borrow_mut().check(ctx);
        sh.push_board.borrow_mut().check(ctx);
        sh.ack_board.borrow().check(ctx);
        if sh.mem_board_on.get() {
            let mut board = sh.mem_board.borrow_mut();
            board.advance_to(ctx, ctx.cycle());
            board.check(ctx);
        }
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

// ---------------------------------------------------------------- sim construction
fn run_scenario(name: &str, seed: u64, peer_auto: bool, scenario: Scenario)
    -> (TestResult, Rc<Shared>)
{
    let mut sim = Sim::new();
    let dut = sim.add_named("pl2", Dut::construct());
    let load_resp_sink = sim.add_named("load_resp_sink", LoadRespSink::construct());
    let store_resp_sink = sim.add_named("store_resp_sink", StoreRespSink::construct());
    let push_sink = sim.add_named("push_sink", PushSink::construct());
    let mem_req_sink = sim.add_named("mem_req_sink", MemReqSink::construct());
    let ack_sink = sim.add_named("ack_sink", AckSink::construct());
    let svc_sink = sim.add_named("svc_sink", PL2ServiceSinkCL::construct());
    bind_pl2_service_sink(&dut, &svc_sink);
    {
        let mut d = dut.borrow_mut();
        bind(&mut d.l1d_pl2_load_resp, &load_resp_sink, LoadRespSink::recv_ref());
        bind(&mut d.l1d_pl2_store_resp, &store_resp_sink, StoreRespSink::recv_ref());
        bind(&mut d.pl2_refill_push, &push_sink, PushSink::recv_ref());
        bind(&mut d.pl2_mem_req, &mem_req_sink, MemReqSink::recv_ref());
        bind(&mut d.cache_ctrl_ack, &ack_sink, AckSink::recv_ref());
    }
    let taps = Taps {
        load_resp: Some(sim.tap(&dut.borrow().l1d_pl2_load_resp.clone(), "load_resp")),
        store_resp: Some(sim.tap(&dut.borrow().l1d_pl2_store_resp.clone(), "store_resp")),
        push: Some(sim.tap(&dut.borrow().pl2_refill_push.clone(), "push")),
        mem_req: Some(sim.tap(&dut.borrow().pl2_mem_req.clone(), "mem_req")),
        ack: Some(sim.tap(&dut.borrow().cache_ctrl_ack.clone(), "ack")),
    };
    macro_rules! agent {
        ($name:literal, $req:ty, $callee:ident) => {{
            let mut caller = Caller::<$req, ()>::unbound();
            bind(&mut caller, &dut, Dut::$callee());
            let ext = sim.declare_external(&caller);
            let seqr = Sequencer::<$req, ()>::new($name);
            let agent = Agent { name: $name, ext, caller: caller.clone(), seqr: seqr.clone() };
            (seqr, Box::new(agent) as Box<dyn Component>, ext, caller)
        }};
    }
    let (load_seqr, a1, _, _) = agent!("load_driver", L1DPL2LoadReq, l1d_pl2_load_req_ref);
    let (store_seqr, a2, _, _) = agent!("store_driver", L1DPL2StoreReq, l1d_pl2_store_req_ref);
    let (ctrl_seqr, a3, _, _) = agent!("ctrl_driver", CacheCtrlCmd, cache_ctrl_cmd_ref);
    let (mem_resp_seqr, a4, mem_resp_ext, mem_resp_caller) =
        agent!("mem_resp_driver", PL2MemResp, pl2_mem_resp_ref);
    sim.elaborate().expect("elaborate PL2CacheCL UVM env");

    let shared = Shared::new(peer_auto);
    let handles = Handles {
        shared: shared.clone(),
        load_seqr,
        store_seqr,
        ctrl_seqr,
        mem_resp_seqr,
        load_resp_sink,
        store_resp_sink,
        push_sink,
        mem_req_sink,
        ack_sink,
        mem_resp_ext,
        mem_resp_caller,
        dut,
    };
    let env = Env { agents: vec![a1, a2, a3, a4], taps, handles, scenario };
    let result = run_test(name, &mut sim, env,
        RunConfig::new().seed(seed).timeout_cycles(30_000).drain_cycles(60));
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
/// Send one item across sequencers (`Ctx::send_one`); see
/// l1d_uvm.rs.
fn send_async<Req: Clone + 'static>(ctx: &Ctx, seqr: Sequencer<Req, ()>, req: Req) -> Rc<Cell<bool>> {
    let done = Rc::new(Cell::new(false));
    let done2 = done.clone();
    let sctx = ctx.clone();
    ctx.spawn("send_one", async move {
        sctx.send_one(&seqr, req).await;
        done2.set(true);
    });
    done
}
async fn send<Req: Clone + 'static>(ctx: &Ctx, seqr: Sequencer<Req, ()>, req: Req) {
    ctx.send_one(&seqr, req).await;
}

fn load_req(addr: u64, size: u8, idx: usize, mem: u8) -> L1DPL2LoadReq {
    L1DPL2LoadReq {
        space: 0,
        phys_addr: addr,
        size,
        idx,
        memory_type: mem,
        cflow_hint: idx,
        ..L1DPL2LoadReq::default()
    }
}
fn store_req(addr: u64, size: u8, data: u64, cbo: u8, idx: usize, mem: u8,
             mask: u64, line: CacheLineBytes) -> L1DPL2StoreReq {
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
fn expect_load(ctx: &Ctx, h: &Handles, idx: usize, val: LoadVal) {
    h.shared.load_board.borrow_mut().write_expected(ctx, (idx, false), val);
}
fn expect_store(ctx: &Ctx, h: &Handles, idx: usize, fault: u16) {
    h.shared.store_board.borrow_mut().write_expected(ctx, (idx, false), fault);
}
fn expect_push(ctx: &Ctx, h: &Handles, la: u64, line: CacheLineBytes) {
    h.shared.push_board.borrow_mut().write_expected(ctx, la, line);
}
fn memclass_of(mem: u8) -> &'static str {
    match mem {
        MEM_TYPE_NC => "nc",
        MEM_TYPE_IO => "io",
        _ => "cacheable",
    }
}
/// Register request metadata so the response monitor samples the
/// orthogonal axes from the observed outcome.
fn note(h: &Handles, is_load: bool, idx: usize, mem: u8, excl: bool, form: &'static str) {
    h.shared.meta.borrow_mut().insert(
        (is_load, idx, false),
        (if is_load { "load" } else { "store" }, memclass_of(mem),
         if excl { "excl" } else { "plain" }, form));
}
fn expect_mem(ctx: &Ctx, h: &Handles, exp: MemExp) {
    h.shared.mem_board.borrow_mut().write_expected(ctx, exp);
}
async fn wait_load_resp(ctx: &Ctx, h: &Handles, n: usize) {
    let sh = h.shared.clone();
    wait_until(ctx, "load resp count", 400, move || sh.load_resp.borrow().len() >= n).await;
}
async fn wait_store_resp(ctx: &Ctx, h: &Handles, n: usize) {
    let sh = h.shared.clone();
    wait_until(ctx, "store resp count", 400, move || sh.store_resp.borrow().len() >= n).await;
}
async fn wait_mem_req(ctx: &Ctx, h: &Handles, n: usize) -> PL2MemReq {
    let sh = h.shared.clone();
    wait_until(ctx, "mem req count", 400, move || sh.mem_req.borrow().len() >= n).await;
    h.shared.mem_req.borrow()[n - 1]
}
/// Memory-peer response with no monitor grant (`exok=0`): an
/// exclusive request answered this way is unsupported/lost (6.3).
async fn mem_respond(ctx: &Ctx, h: &Handles, req: PL2MemReq, data: CacheLineBytes, error: bool) {
    mem_respond_exok(ctx, h, req, data, error, false).await;
}

/// Memory-peer response carrying an explicit system-monitor
/// verdict. A lost SC (`excl` write, `exok=0`) performs no write.
async fn mem_respond_exok(ctx: &Ctx, h: &Handles, req: PL2MemReq, data: CacheLineBytes,
                          error: bool, exok: bool) {
    h.shared.mem_outstanding.set(h.shared.mem_outstanding.get() - 1);
    // Keep the byte model coherent for later reads.
    if req.is_write && !error && (!req.excl || exok) {
        h.shared.mem_write(req.paddr, &req.data[..(req.size as usize).min(64)]);
    }
    send(ctx, h.mem_resp_seqr.clone(),
        PL2MemResp { id: req.id, data, error, exok }).await;
}

// ---------------------------------------------------------------- directed core
fn directed_core(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let sh = h.shared.clone();
        ctx.wait_cycles(2).await;

        // A. Miss coalescing: two same-line loads, one MSHR, one memory
        //    read, one push, two responses with original keys (2.3/3.3).
        let mut l1 = load_req(0x1000, 4, 1, MEM_TYPE_CACHEABLE);
        l1.want_refill = true;
        let mut l2 = load_req(0x1004, 4, 2, MEM_TYPE_CACHEABLE);
        l2.is_frag1 = true;
        expect_load(&ctx, &h, 1, (extract(&line_seed(0x1000), 0, 4), 0, false, DCACHE_BEAT_ZERO));
        h.shared.load_board.borrow_mut().write_expected(&ctx, (2, true),
            (extract(&line_seed(0x1000), 4, 4), 0, false, DCACHE_BEAT_ZERO));
        expect_push(&ctx, &h, 0x1000, line_seed(0x1000));
        sh.op("load_miss"); sh.op("load_coalesce"); sh.op("push_refill");
        sh.access("load", "cacheable");
        let d1 = send_async(&ctx, h.load_seqr.clone(), l1);
        let d2 = send_async(&ctx, h.load_seqr.clone(), l2);
        while !d1.get() || !d2.get() {
            ctx.next_cycle().await;
        }
        let req = wait_mem_req(&ctx, &h, 1).await;
        check(&ctx, req.paddr == 0x1000 && req.size == 64 && !req.is_write,
            "miss must issue one full-line memory read".into());
        mem_respond(&ctx, &h, req, line_seed(0x1000), false).await;
        wait_load_resp(&ctx, &h, 2).await;
        ctx.wait_cycles(4).await;
        check(&ctx, sh.mem_req.borrow().len() == 1, "coalesced loads must share one fill".into());
        check(&ctx, sh.push.borrow().len() == 1, "exactly one refill push expected".into());

        // Hit with want_refill: refresh push, no memory traffic.
        let mut l3 = load_req(0x1008, 4, 3, MEM_TYPE_CACHEABLE);
        l3.want_refill = true;
        expect_load(&ctx, &h, 3, (extract(&line_seed(0x1000), 8, 4), 0, false, DCACHE_BEAT_ZERO));
        expect_push(&ctx, &h, 0x1000, line_seed(0x1000));
        sh.op("load_hit"); sh.op("push_refresh");
        send(&ctx, h.load_seqr.clone(), l3).await;
        wait_load_resp(&ctx, &h, 3).await;
        ctx.wait_cycles(4).await;
        check(&ctx, sh.mem_req.borrow().len() == 1, "hit must not fetch from memory".into());
        check(&ctx, sh.push.borrow().len() == 2, "hit want_refill must refresh-push".into());

        // Hit without want_refill: no push. Bank-mapped hit beat (3.2).
        expect_load(&ctx, &h, 4, (extract(&line_seed(0x1000), 12, 4), 0, false, DCACHE_BEAT_ZERO));
        send(&ctx, h.load_seqr.clone(), load_req(0x100C, 4, 4, MEM_TYPE_CACHEABLE)).await;
        wait_load_resp(&ctx, &h, 4).await;
        ctx.wait_cycles(4).await;
        check(&ctx, sh.push.borrow().len() == 2, "no push without want_refill".into());
        let bm = bank_map(&[(0, 0), (1, 1), (2, 2)]);
        let mut l5 = load_req(0x1000, 16, 5, MEM_TYPE_CACHEABLE);
        l5.use_bank_map = true;
        l5.bank_map = bm;
        expect_load(&ctx, &h, 5,
            (extract(&line_seed(0x1000), 0, 16), 0, false, beat_of(&line_seed(0x1000), &bm)));
        sh.op("load_bankmap"); sh.access("load", "bankmap");
        send(&ctx, h.load_seqr.clone(), l5).await;
        wait_load_resp(&ctx, &h, 5).await;

        // B. Partial drain miss merges at install; full drain installs
        //    dirty with no fetch; scalar and ZERO ordered stores (3.5).
        let mut drain_line = CACHE_LINE_ZERO;
        drain_line[0..4].copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
        sh.op("store_drain_partial"); sh.access("store", "cacheable");
        send(&ctx, h.store_seqr.clone(),
            store_req(0x2040, 64, 0, CBO_NONE, 0, MEM_TYPE_CACHEABLE, 0xF, drain_line)).await;
        let req = wait_mem_req(&ctx, &h, 2).await;
        check(&ctx, req.paddr == 0x2040 && !req.is_write,
            "partial drain miss must acquire missing bytes".into());
        mem_respond(&ctx, &h, req, line_seed(0x2040), false).await;
        ctx.wait_cycles(8).await;
        let merged = overlay(&line_seed(0x2040), &drain_line, 0xF);
        expect_load(&ctx, &h, 6, (extract(&merged, 0, 8), 0, false, DCACHE_BEAT_ZERO));
        send(&ctx, h.load_seqr.clone(), load_req(0x2040, 8, 6, MEM_TYPE_CACHEABLE)).await;
        wait_load_resp(&ctx, &h, 6).await;
        {
            let peek = h.dut.borrow().peek_fresh(0x2040);
            check(&ctx, peek.map(|(d, m)| d == merged && m == u64::MAX).unwrap_or(false),
                "peek_fresh must return merged resident line".into());
            sh.op("peek_fresh");
        }

        sh.op("store_drain_full");
        send(&ctx, h.store_seqr.clone(),
            store_req(0x2080, 64, 0, CBO_NONE, 0, MEM_TYPE_CACHEABLE, u64::MAX, line_seed(0x2080))).await;
        ctx.wait_cycles(6).await;
        check(&ctx, sh.mem_req.borrow().len() == 2, "full overwrite must not fetch".into());
        check(&ctx, sh.store_resp.borrow().is_empty(),
            "drain write has no store response (1.2)".into());

        expect_store(&ctx, &h, 7, 0);
        sh.op("store_scalar_hit");
        send(&ctx, h.store_seqr.clone(),
            store_req(0x2088, 2, 0x1234, CBO_NONE, 7, MEM_TYPE_CACHEABLE, 0, CACHE_LINE_ZERO)).await;
        wait_store_resp(&ctx, &h, 1).await;
        check(&ctx, sh.mem_req.borrow().len() == 2, "scalar hit store must not fetch".into());

        expect_store(&ctx, &h, 8, 0);
        sh.op("store_scalar_miss");
        send(&ctx, h.store_seqr.clone(),
            store_req(0x20C4, 4, 0xDEAD_BEEF, CBO_NONE, 8, MEM_TYPE_CACHEABLE, 0, CACHE_LINE_ZERO)).await;
        let req = wait_mem_req(&ctx, &h, 3).await;
        check(&ctx, sh.store_resp.borrow().len() == 1,
            "scalar store response must wait for install".into());
        mem_respond(&ctx, &h, req, line_seed(0x20C0), false).await;
        wait_store_resp(&ctx, &h, 2).await;

        expect_store(&ctx, &h, 9, 0);
        sh.op("store_zero");
        send(&ctx, h.store_seqr.clone(),
            store_req(0x2100, 64, 0, CBO_ZERO, 9, MEM_TYPE_CACHEABLE, 0, CACHE_LINE_ZERO)).await;
        wait_store_resp(&ctx, &h, 3).await;
        check(&ctx, sh.mem_req.borrow().len() == 3, "CBO.ZERO full block must not fetch".into());
        expect_load(&ctx, &h, 10, (0, 0, false, DCACHE_BEAT_ZERO));
        send(&ctx, h.load_seqr.clone(), load_req(0x2100, 8, 10, MEM_TYPE_CACHEABLE)).await;
        wait_load_resp(&ctx, &h, 7).await;

        // C. Maintenance: dirty flush/clean ack after writeback
        //    completion in memory; clean preserves; inval removes (3.8).
        sh.ack_board.borrow_mut().write_expected(&ctx, 1);
        sh.op("cbo_flush"); sh.op("wb_maint");
        send(&ctx, h.ctrl_seqr.clone(), CacheCtrlCmd { space: 0, op: CBO_FLUSH, line_addr: 0x2080, tag: 1 }).await;
        let req = wait_mem_req(&ctx, &h, 4).await;
        check(&ctx, req.is_write && req.paddr == 0x2080, "dirty flush must write back".into());
        ctx.wait_cycles(3).await;
        check(&ctx, sh.ack.borrow().is_empty(), "ack must wait for writeback completion".into());
        mem_respond(&ctx, &h, req, CACHE_LINE_ZERO, false).await;
        let sh2 = sh.clone();
        wait_until(&ctx, "flush ack", 100, move || sh2.ack.borrow().len() >= 1).await;

        send(&ctx, h.store_seqr.clone(),
            store_req(0x2140, 64, 0, CBO_NONE, 0, MEM_TYPE_CACHEABLE, u64::MAX, line_seed(0x2140))).await;
        ctx.wait_cycles(6).await;
        sh.ack_board.borrow_mut().write_expected(&ctx, 2);
        sh.op("cbo_clean");
        send(&ctx, h.ctrl_seqr.clone(), CacheCtrlCmd { space: 0, op: CBO_CLEAN, line_addr: 0x2140, tag: 2 }).await;
        let req = wait_mem_req(&ctx, &h, 5).await;
        check(&ctx, req.is_write && req.paddr == 0x2140, "dirty clean must write back".into());
        mem_respond(&ctx, &h, req, CACHE_LINE_ZERO, false).await;
        let sh2 = sh.clone();
        wait_until(&ctx, "clean ack", 100, move || sh2.ack.borrow().len() >= 2).await;
        expect_load(&ctx, &h, 11, (extract(&line_seed(0x2140), 0, 4), 0, false, DCACHE_BEAT_ZERO));
        send(&ctx, h.load_seqr.clone(), load_req(0x2140, 4, 11, MEM_TYPE_CACHEABLE)).await;
        wait_load_resp(&ctx, &h, 8).await;
        check(&ctx, sh.mem_req.borrow().len() == 5, "clean must preserve resident copy".into());

        sh.ack_board.borrow_mut().write_expected(&ctx, 3);
        sh.op("cbo_inval");
        send(&ctx, h.ctrl_seqr.clone(), CacheCtrlCmd { space: 0, op: CBO_INVAL, line_addr: 0x1000, tag: 3 }).await;
        let sh2 = sh.clone();
        wait_until(&ctx, "inval ack", 100, move || sh2.ack.borrow().len() >= 3).await;
        expect_load(&ctx, &h, 12, (extract(&line_seed(0x1000), 0, 4), 0, false, DCACHE_BEAT_ZERO));
        send(&ctx, h.load_seqr.clone(), load_req(0x1000, 4, 12, MEM_TYPE_CACHEABLE)).await;
        let req = wait_mem_req(&ctx, &h, 6).await;
        mem_respond(&ctx, &h, req, line_seed(0x1000), false).await;
        wait_load_resp(&ctx, &h, 9).await;

        // D. Uncached exact transfers (6.1): scalar, scattered beat,
        //    gap-free span, IO scattered fault, zero-byte, NC store.
        expect_load(&ctx, &h, 20, (0x1122_3344, 0, false, DCACHE_BEAT_ZERO));
        sh.op("load_nc"); sh.access("load", "nc");
        send(&ctx, h.load_seqr.clone(), load_req(0x3004, 4, 20, MEM_TYPE_NC)).await;
        let req = wait_mem_req(&ctx, &h, 7).await;
        check(&ctx, req.paddr == 0x3004 && req.size == 4 && req.memory_type == MEM_TYPE_NC,
            "NC scalar transfer must be exact".into());
        let mut data = CACHE_LINE_ZERO;
        data[0..4].copy_from_slice(&[0x44, 0x33, 0x22, 0x11]);
        mem_respond(&ctx, &h, req, data, false).await;
        wait_load_resp(&ctx, &h, 10).await;

        let bm = bank_map(&[(0, 0), (1, 1), (2, 2)]);
        let mut scattered = load_req(0x3000, 16, 21, MEM_TYPE_NC);
        scattered.use_bank_map = true;
        scattered.bank_map = bm;
        let mut exp_beat = DCACHE_BEAT_ZERO;
        exp_beat[0] = 0xA0; exp_beat[1] = 0xA1; exp_beat[2] = 0xA2;
        expect_load(&ctx, &h, 21, (0, 0, false, exp_beat)); // legacy: scalar data field is 0 for scattered NC beat
        sh.op("nc_exact_scattered");
        send(&ctx, h.load_seqr.clone(), scattered).await;
        for (i, (addr, val)) in [(0x3000u64, 0xA0u8), (0x3011, 0xA1), (0x3022, 0xA2)].iter().enumerate() {
            let req = wait_mem_req(&ctx, &h, 8 + i).await;
            check(&ctx, req.paddr == *addr && req.size == 1,
                format!("scattered NC beat must sequence exact bytes, got {:#x} size {}", req.paddr, req.size));
            let mut d = CACHE_LINE_ZERO;
            d[0] = *val;
            mem_respond(&ctx, &h, req, d, false).await;
        }
        wait_load_resp(&ctx, &h, 11).await;

        let bm2 = bank_map(&[(0, 1), (1, 1), (2, 1), (3, 1)]);
        let mut span = load_req(0x4010, 4, 22, MEM_TYPE_NC);
        span.use_bank_map = true;
        span.bank_map = bm2;
        let mut exp_beat = DCACHE_BEAT_ZERO;
        exp_beat[0..4].copy_from_slice(&[0x11, 0x22, 0x33, 0x44]);
        expect_load(&ctx, &h, 22, (0x4433_2211, 0, false, exp_beat));
        sh.op("nc_exact_span");
        send(&ctx, h.load_seqr.clone(), span).await;
        let req = wait_mem_req(&ctx, &h, 11).await;
        check(&ctx, req.paddr == 0x4010 && req.size == 4,
            "gap-free NC span must issue as that span only".into());
        let mut d = CACHE_LINE_ZERO;
        d[0..4].copy_from_slice(&[0x11, 0x22, 0x33, 0x44]);
        mem_respond(&ctx, &h, req, d, false).await;
        wait_load_resp(&ctx, &h, 12).await;

        let mut io_scattered = load_req(0x5000, 16, 23, MEM_TYPE_IO);
        io_scattered.use_bank_map = true;
        io_scattered.bank_map = bm;
        expect_load(&ctx, &h, 23, (0, 1, false, DCACHE_BEAT_ZERO));
        sh.op("load_io"); sh.op("nc_fault_before_issue");
        send(&ctx, h.load_seqr.clone(), io_scattered).await;
        wait_load_resp(&ctx, &h, 13).await;
        check(&ctx, sh.mem_req.borrow().len() == 11,
            "scattered device beat must fault before issue".into());

        expect_load(&ctx, &h, 24, (0, 0, false, DCACHE_BEAT_ZERO));
        sh.op("zero_byte");
        send(&ctx, h.load_seqr.clone(), load_req(0x3000, 0, 24, MEM_TYPE_NC)).await;
        wait_load_resp(&ctx, &h, 14).await;
        expect_store(&ctx, &h, 25, 0);
        send(&ctx, h.store_seqr.clone(),
            store_req(0x3000, 0, 0, CBO_NONE, 25, MEM_TYPE_NC, 0, CACHE_LINE_ZERO)).await;
        wait_store_resp(&ctx, &h, 4).await;
        check(&ctx, sh.mem_req.borrow().len() == 11,
            "zero-byte NC requests must complete with no transfer".into());

        expect_store(&ctx, &h, 26, 0);
        sh.op("store_nc"); sh.access("store", "nc");
        send(&ctx, h.store_seqr.clone(),
            store_req(0x3008, 4, 0xAABB_CCDD, CBO_NONE, 26, MEM_TYPE_NC, 0, CACHE_LINE_ZERO)).await;
        let req = wait_mem_req(&ctx, &h, 12).await;
        check(&ctx, req.is_write && req.paddr == 0x3008 && req.size == 4
                && extract(&req.data, 0, 4) == 0xAABB_CCDD,
            "NC store transfer must be exact with payload at byte 0".into());
        mem_respond(&ctx, &h, req, CACHE_LINE_ZERO, false).await;
        wait_store_resp(&ctx, &h, 5).await;

        expect_store(&ctx, &h, 27, 1);
        send(&ctx, h.store_seqr.clone(),
            store_req(0x3000, 16, 0xFF, CBO_NONE, 27, MEM_TYPE_NC, 0, CACHE_LINE_ZERO)).await;
        wait_store_resp(&ctx, &h, 6).await;
        check(&ctx, sh.mem_req.borrow().len() == 12,
            "oversize NC scalar store must fault before issue".into());

        // E. Cacheable load with excl set: exclusive form is NC-only
        // (6.3), so no monitor operation occurs and exok stays clear;
        // the NC grant/no-grant pair is in orthogonal + spec probe.
        let mut excl = load_req(0x2280, 4, 30, MEM_TYPE_CACHEABLE);
        excl.excl = true;
        expect_load(&ctx, &h, 30, (extract(&line_seed(0x2280), 0, 4), 0, false, DCACHE_BEAT_ZERO));
        sh.op("load_excl"); sh.access("load", "excl");
        send(&ctx, h.load_seqr.clone(), excl).await;
        let req = wait_mem_req(&ctx, &h, 13).await;
        mem_respond(&ctx, &h, req, line_seed(0x2280), false).await;
        wait_load_resp(&ctx, &h, 15).await;

        // F. Fill fault: no install, no push, fault data zero (3.9);
        //    scalar store fill fault responds with fault.
        let mut fload = load_req(0x2240, 4, 40, MEM_TYPE_CACHEABLE);
        fload.want_refill = true;
        expect_load(&ctx, &h, 40, (0, 1, false, DCACHE_BEAT_ZERO));
        sh.op("fill_fault");
        let pushes_before = sh.push.borrow().len();
        send(&ctx, h.load_seqr.clone(), fload).await;
        let req = wait_mem_req(&ctx, &h, 14).await;
        mem_respond(&ctx, &h, req, line_seed(0x2240), true).await;
        wait_load_resp(&ctx, &h, 16).await;
        ctx.wait_cycles(4).await;
        check(&ctx, sh.push.borrow().len() == pushes_before,
            "faulted fill must not push a refill".into());
        expect_load(&ctx, &h, 41, (extract(&line_seed(0x2240), 0, 4), 0, false, DCACHE_BEAT_ZERO));
        send(&ctx, h.load_seqr.clone(), load_req(0x2240, 4, 41, MEM_TYPE_CACHEABLE)).await;
        let req = wait_mem_req(&ctx, &h, 15).await;
        mem_respond(&ctx, &h, req, line_seed(0x2240), false).await;
        wait_load_resp(&ctx, &h, 17).await;
        // Retry install may evict a dirty victim: answer its writeback
        // before counting further memory requests.
        ctx.wait_cycles(6).await;
        let mut next_req = 16usize;
        if sh.mem_req.borrow().len() >= next_req {
            let wb = sh.mem_req.borrow()[next_req - 1];
            check(&ctx, wb.is_write, "retry install extra request must be a victim writeback".into());
            mem_respond(&ctx, &h, wb, CACHE_LINE_ZERO, false).await;
            next_req += 1;
            ctx.wait_cycles(6).await;
        }

        expect_store(&ctx, &h, 42, 1);
        send(&ctx, h.store_seqr.clone(),
            store_req(0x22C4, 4, 0x77, CBO_NONE, 42, MEM_TYPE_CACHEABLE, 0, CACHE_LINE_ZERO)).await;
        let req = wait_mem_req(&ctx, &h, next_req).await;
        check(&ctx, !req.is_write && req.paddr == 0x22C0,
            "scalar store fill read expected".into());
        mem_respond(&ctx, &h, req, CACHE_LINE_ZERO, true).await;
        wait_store_resp(&ctx, &h, 7).await;
        next_req += 1;

        // G. Dirty victim writeback on install (3.3/3.4).
        send(&ctx, h.store_seqr.clone(),
            store_req(0x21C0, 64, 0, CBO_NONE, 0, MEM_TYPE_CACHEABLE, u64::MAX, line_seed(0x21C0))).await;
        ctx.wait_cycles(6).await;
        if sh.mem_req.borrow().len() >= next_req {
            let wb = sh.mem_req.borrow()[next_req - 1];
            check(&ctx, wb.is_write, "victim drain extra request must be a writeback".into());
            mem_respond(&ctx, &h, wb, CACHE_LINE_ZERO, false).await;
            next_req += 1;
            ctx.wait_cycles(6).await;
        }
        let mut vload = load_req(0x22C0, 4, 50, MEM_TYPE_CACHEABLE);
        vload.want_refill = true;
        expect_load(&ctx, &h, 50, (extract(&line_seed(0x22C0), 0, 4), 0, false, DCACHE_BEAT_ZERO));
        expect_push(&ctx, &h, 0x22C0, line_seed(0x22C0));
        sh.op("wb_dirty_victim");
        send(&ctx, h.load_seqr.clone(), vload).await;
        let req = wait_mem_req(&ctx, &h, next_req).await;
        check(&ctx, !req.is_write && req.paddr == 0x22C0, "victim test fill read expected".into());
        mem_respond(&ctx, &h, req, line_seed(0x22C0), false).await;
        let wb = wait_mem_req(&ctx, &h, next_req + 1).await;
        check(&ctx, wb.is_write && (wb.paddr == 0x20C0 || wb.paddr == 0x21C0),
            format!("dirty victim must write back, got {:#x} write={}", wb.paddr, wb.is_write));
        mem_respond(&ctx, &h, wb, CACHE_LINE_ZERO, false).await;
        wait_load_resp(&ctx, &h, 18).await;
        ctx.wait_cycles(6).await;
    })
}

// ---------------------------------------------------------------- resource limits
fn resource_limits(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let sh = h.shared.clone();
        ctx.wait_cycles(2).await;

        // Waiter-full load: 4 waiters coalesce, 5th held, no second
        // same-line MSHR (2.3); held load hits after install.
        sh.op("waiter_full");
        for i in 1..=5usize {
            expect_load(&ctx, &h, i,
                (extract(&line_seed(0x1000), (i - 1) * 4, 4), 0, false, DCACHE_BEAT_ZERO));
        }
        let mut dones = Vec::new();
        for i in 1..=5usize {
            dones.push(send_async(&ctx, h.load_seqr.clone(),
                load_req(0x1000 + ((i - 1) * 4) as u64, 4, i, MEM_TYPE_CACHEABLE)));
        }
        ctx.wait_cycles(6).await;
        check(&ctx, sh.mem_req.borrow().len() == 1,
            "waiter-full must not allocate a second same-line MSHR".into());
        let req = sh.mem_req.borrow()[0];
        mem_respond(&ctx, &h, req, line_seed(0x1000), false).await;
        wait_load_resp(&ctx, &h, 5).await;
        check(&ctx, sh.mem_req.borrow().len() == 1, "held load must hit after install".into());
        for d in dones {
            while !d.get() {
                ctx.next_cycle().await;
            }
        }

        // Waiter-full store: 5 partial drains, one fill, all bytes land.
        for i in 0..5u64 {
            let mut line = CACHE_LINE_ZERO;
            line[i as usize] = 0x50 + i as u8;
            send_async(&ctx, h.store_seqr.clone(),
                store_req(0x2000, 64, 0, CBO_NONE, 0, MEM_TYPE_CACHEABLE, 1u64 << i, line));
        }
        let req = wait_mem_req(&ctx, &h, 2).await;
        ctx.wait_cycles(4).await;
        check(&ctx, sh.mem_req.borrow().len() == 2,
            "waiter-full store must not allocate a second MSHR".into());
        mem_respond(&ctx, &h, req, line_seed(0x2000), false).await;
        ctx.wait_cycles(12).await;
        {
            let peek = h.dut.borrow().peek_fresh(0x2000).expect("installed line");
            check(&ctx, peek.0[0..5] == [0x50, 0x51, 0x52, 0x53, 0x54]
                    && peek.0[5] == line_seed(0x2000)[5],
                "all coalesced drain bytes must land".into());
        }

        // Response-token full: hits held, none dropped (2.3 result
        // destination reservation).
        sh.op("token_full");
        send(&ctx, h.store_seqr.clone(),
            store_req(0x2100, 64, 0, CBO_NONE, 0, MEM_TYPE_CACHEABLE, u64::MAX, line_seed(0x2100))).await;
        ctx.wait_cycles(6).await;
        h.load_resp_sink.borrow_mut().stall = true;
        for i in 1..=18usize {
            expect_load(&ctx, &h, 100 + i,
                (extract(&line_seed(0x2100), ((i - 1) % 2) * 4, 4), 0, false, DCACHE_BEAT_ZERO));
        }
        let mut dones = Vec::new();
        for i in 1..=18usize {
            dones.push(send_async(&ctx, h.load_seqr.clone(),
                load_req(0x2100 + (((i - 1) % 2) * 4) as u64, 4, 100 + i, MEM_TYPE_CACHEABLE)));
            if i % 2 == 0 {
                ctx.wait_cycles(1).await;
            }
        }
        ctx.wait_cycles(6).await;
        check(&ctx, sh.load_resp.borrow().len() == 5,
            "stalled sink must see no responses".into());
        h.load_resp_sink.borrow_mut().stall = false;
        wait_load_resp(&ctx, &h, 23).await;
        for d in dones {
            while !d.get() {
                ctx.next_cycle().await;
            }
        }

        // mem_id never reused while outstanding across wrap (5.2
        // identity lifetime, legacy flat-port form).
        sh.op("mem_id_wrap");
        expect_load(&ctx, &h, 200, (extract(&line_seed(0x2200), 0, 4), 0, false, DCACHE_BEAT_ZERO));
        let base = sh.mem_req.borrow().len();
        send(&ctx, h.load_seqr.clone(), load_req(0x2200, 4, 200, MEM_TYPE_CACHEABLE)).await;
        let fill = wait_mem_req(&ctx, &h, base + 1).await;
        for i in 0..16usize {
            expect_load(&ctx, &h, 201 + i, (0, 0, false, DCACHE_BEAT_ZERO));
            send(&ctx, h.load_seqr.clone(),
                load_req(0x8000 + (i as u64) * 4, 4, 201 + i, MEM_TYPE_NC)).await;
            let req = wait_mem_req(&ctx, &h, base + 2 + i).await;
            check(&ctx, req.id != fill.id,
                format!("mem_id {} reused while fill outstanding", req.id));
            mem_respond(&ctx, &h, req, CACHE_LINE_ZERO, false).await;
            wait_load_resp(&ctx, &h, 24 + i).await;
        }
        check(&ctx, sh.mem_req.borrow()[base + 16].id == fill.id.wrapping_add(1) & 15,
            "wrap candidate must skip the live ID".into());
        mem_respond(&ctx, &h, fill, line_seed(0x2200), false).await;
        wait_load_resp(&ctx, &h, 40).await;

        // Maintenance serializes with a same-line MSHR (3.8): ack waits
        // for install, then removes the line.
        sh.op("maint_mshr_serialize");
        expect_load(&ctx, &h, 300, (extract(&line_seed(0x2340), 0, 4), 0, false, DCACHE_BEAT_ZERO));
        let base = sh.mem_req.borrow().len();
        send(&ctx, h.load_seqr.clone(), load_req(0x2340, 4, 300, MEM_TYPE_CACHEABLE)).await;
        let fill = wait_mem_req(&ctx, &h, base + 1).await;
        sh.ack_board.borrow_mut().write_expected(&ctx, 0x66);
        send(&ctx, h.ctrl_seqr.clone(), CacheCtrlCmd { space: 0, op: CBO_FLUSH, line_addr: 0x2340, tag: 0x66 }).await;
        ctx.wait_cycles(5).await;
        check(&ctx, sh.ack.borrow().is_empty(),
            "maintenance ack must not precede fill install".into());
        mem_respond(&ctx, &h, fill, line_seed(0x2340), false).await;
        let sh2 = sh.clone();
        wait_until(&ctx, "maint ack", 200, move || sh2.ack.borrow().len() >= 1).await;
        wait_load_resp(&ctx, &h, 41).await;
        expect_load(&ctx, &h, 301, (extract(&line_seed(0x2340), 0, 4), 0, false, DCACHE_BEAT_ZERO));
        send(&ctx, h.load_seqr.clone(), load_req(0x2340, 4, 301, MEM_TYPE_CACHEABLE)).await;
        let req = wait_mem_req(&ctx, &h, base + 2).await;
        mem_respond(&ctx, &h, req, line_seed(0x2340), false).await;
        wait_load_resp(&ctx, &h, 42).await;
        ctx.wait_cycles(6).await;
    })
}

// ---------------------------------------------------------------- spec divergence probes
/// Spec 3.8/L1D 3.6: ZERO supplies zero bytes for the selected span
/// only; a partial ZERO must not zero the whole line.
fn spec_partial_zero_span_only(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        h.shared.op("partial_zero_span");
        ctx.wait_cycles(2).await;
        send(&ctx, h.store_seqr.clone(),
            store_req(0x2000, 64, 0, CBO_NONE, 0, MEM_TYPE_CACHEABLE, u64::MAX, line_seed(0x2000))).await;
        ctx.wait_cycles(6).await;
        expect_store(&ctx, &h, 1, 0);
        send(&ctx, h.store_seqr.clone(),
            store_req(0x2010, 16, 0, CBO_ZERO, 1, MEM_TYPE_CACHEABLE, 0, CACHE_LINE_ZERO)).await;
        wait_store_resp(&ctx, &h, 1).await;
        expect_load(&ctx, &h, 2, (extract(&line_seed(0x2000), 0, 8), 0, false, DCACHE_BEAT_ZERO));
        send(&ctx, h.load_seqr.clone(), load_req(0x2000, 8, 2, MEM_TYPE_CACHEABLE)).await;
        expect_load(&ctx, &h, 3, (0, 0, false, DCACHE_BEAT_ZERO));
        send(&ctx, h.load_seqr.clone(), load_req(0x2010, 8, 3, MEM_TYPE_CACHEABLE)).await;
        wait_load_resp(&ctx, &h, 2).await;
        ctx.wait_cycles(4).await;
    })
}

/// Spec 3.8: INVAL discards dirty bytes only with explicit permission
/// for destructive invalidation; otherwise flush semantics. No such
/// permission exists on the legacy command, so dirty bytes must
/// reach memory before the ack.
fn spec_inval_dirty_must_not_discard(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        h.shared.op("dirty_inval_flush");
        let sh = h.shared.clone();
        ctx.wait_cycles(2).await;
        let mut dirty = line_seed(0x2000);
        dirty[0] = 0x5A;
        send(&ctx, h.store_seqr.clone(),
            store_req(0x2000, 64, 0, CBO_NONE, 0, MEM_TYPE_CACHEABLE, u64::MAX, dirty)).await;
        ctx.wait_cycles(6).await;
        sh.ack_board.borrow_mut().write_expected(&ctx, 9);
        send(&ctx, h.ctrl_seqr.clone(), CacheCtrlCmd { space: 0, op: CBO_INVAL, line_addr: 0x2000, tag: 9 }).await;
        ctx.wait_cycles(8).await;
        let wb = sh.mem_req.borrow().iter().find(|r| r.is_write && r.paddr == 0x2000).copied();
        check(&ctx, wb.is_some(),
            "INVAL of a dirty line discarded dirty bytes with no writeback".into());
        if let Some(wb) = wb {
            mem_respond(&ctx, &h, wb, CACHE_LINE_ZERO, false).await;
        }
        let sh2 = sh.clone();
        wait_until(&ctx, "inval ack", 100, move || sh2.ack.borrow().len() >= 1).await;
        // The dirty byte must be the memory version afterwards.
        expect_load(&ctx, &h, 2, (extract(&dirty, 0, 4), 0, false, DCACHE_BEAT_ZERO));
        let base = sh.mem_req.borrow().len();
        send(&ctx, h.load_seqr.clone(), load_req(0x2000, 4, 2, MEM_TYPE_CACHEABLE)).await;
        let req = wait_mem_req(&ctx, &h, base + 1).await;
        mem_respond(&ctx, &h, req, sh.mem_line(0x2000), false).await;
        wait_load_resp(&ctx, &h, 1).await;
        ctx.wait_cycles(4).await;
    })
}

/// Spec 6.3: PL2 returns the system monitor verdict in `exok`. The
/// legacy memory port carries no verdict, so `exok=1` with no monitor
/// grant in the model is fabricated.
fn spec_excl_verdict_scenario(ctx: Ctx, h: Handles)
    -> Pin<Box<dyn Future<Output = ()>>>
{
    Box::pin(async move {
        ctx.wait_cycles(2).await;
        let mut r = load_req(0x3000, 4, 1, MEM_TYPE_NC);
        r.excl = true;
        note(&h, true, 1, MEM_TYPE_NC, true, "scalar");
        expect_load(&ctx, &h, 1, (0x1122_3344, 0, false, DCACHE_BEAT_ZERO));
        send(&ctx, h.load_seqr.clone(), r).await;
        let req = wait_mem_req(&ctx, &h, 1).await;
        let mut data = CACHE_LINE_ZERO;
        data[0..4].copy_from_slice(&[0x44, 0x33, 0x22, 0x11]);
        mem_respond(&ctx, &h, req, data, false).await;
        wait_load_resp(&ctx, &h, 1).await;
        ctx.wait_cycles(4).await;
    })
}

/// Spec 6.1: an unsupported transfer shape faults before commitment
/// to a side effect. A maintenance operation on an NC address is not
/// a cacheable line operation and must not complete with fault=0.
fn spec_nc_maintenance_scenario(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        h.shared.op("nc_maint_fault");
        note(&h, false, 1, MEM_TYPE_NC, false, "cbo");
        ctx.wait_cycles(2).await;
        expect_store(&ctx, &h, 1, 1);
        send(&ctx, h.store_seqr.clone(),
            store_req(0x3000, 64, 0, CBO_INVAL, 1, MEM_TYPE_NC, 0, CACHE_LINE_ZERO)).await;
        wait_store_resp(&ctx, &h, 1).await;
        ctx.wait_cycles(4).await;
    })
}

/// Spec 3.3: victim selection prefers an invalid unreserved way
/// before tree-PLRU eviction of a valid way.
fn spec_victim_prefers_invalid_way(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        h.shared.op("victim_invalid_way");
        let sh = h.shared.clone();
        ctx.wait_cycles(2).await;
        // Fill both ways of set 0, touch B, invalidate B.
        for (idx, la) in [(1usize, 0x2000u64), (2, 0x2100)] {
            expect_load(&ctx, &h, idx, (extract(&line_seed(la), 0, 4), 0, false, DCACHE_BEAT_ZERO));
            send(&ctx, h.load_seqr.clone(), load_req(la, 4, idx, MEM_TYPE_CACHEABLE)).await;
            let req = wait_mem_req(&ctx, &h, idx).await;
            mem_respond(&ctx, &h, req, line_seed(la), false).await;
            wait_load_resp(&ctx, &h, idx).await;
        }
        expect_load(&ctx, &h, 3, (extract(&line_seed(0x2100), 0, 4), 0, false, DCACHE_BEAT_ZERO));
        send(&ctx, h.load_seqr.clone(), load_req(0x2100, 4, 3, MEM_TYPE_CACHEABLE)).await;
        wait_load_resp(&ctx, &h, 3).await;
        sh.ack_board.borrow_mut().write_expected(&ctx, 4);
        send(&ctx, h.ctrl_seqr.clone(), CacheCtrlCmd { space: 0, op: CBO_INVAL, line_addr: 0x2100, tag: 4 }).await;
        let sh2 = sh.clone();
        wait_until(&ctx, "inval ack", 100, move || sh2.ack.borrow().len() >= 1).await;
        // Fill C: must take the invalid way, preserving A.
        expect_load(&ctx, &h, 4, (extract(&line_seed(0x2200), 0, 4), 0, false, DCACHE_BEAT_ZERO));
        send(&ctx, h.load_seqr.clone(), load_req(0x2200, 4, 4, MEM_TYPE_CACHEABLE)).await;
        let req = wait_mem_req(&ctx, &h, 3).await;
        mem_respond(&ctx, &h, req, line_seed(0x2200), false).await;
        wait_load_resp(&ctx, &h, 4).await;
        ctx.wait_cycles(6).await;
        expect_load(&ctx, &h, 5, (extract(&line_seed(0x2000), 0, 4), 0, false, DCACHE_BEAT_ZERO));
        let mem_before = sh.mem_req.borrow().len();
        send(&ctx, h.load_seqr.clone(), load_req(0x2000, 4, 5, MEM_TYPE_CACHEABLE)).await;
        ctx.wait_cycles(10).await;
        let evicted = sh.mem_req.borrow().len() > mem_before;
        check(&ctx, !evicted,
            "valid way evicted while an invalid way was available (3.3)".into());
        if evicted {
            let req = sh.mem_req.borrow()[mem_before];
            mem_respond(&ctx, &h, req, line_seed(0x2000), false).await;
        }
        wait_load_resp(&ctx, &h, 5).await;
        ctx.wait_cycles(4).await;
    })
}

// ---------------------------------------------------------------- constrained-random ref model
// Sequential operations against the reactive memory peer. Model:
// resident map (line -> bytes, dirty), memory byte model in Shared
// (peer writes land there), push exactly on want_refill, maintenance
// ack after writeback, NC exact against the byte model.
fn random_refmodel(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let sh = h.shared.clone();
        let mut rng = ctx.rng("pl2_random");
        let ops = ctx.knob_u64("ops", 100);
        let pool: [u64; 8] = [0x2000, 0x2040, 0x2080, 0x20C0, 0x2100, 0x2140, 0x2180, 0x21C0];
        let mut resident: HashMap<u64, (CacheLineBytes, bool)> = HashMap::new();
        let mut idx = 1000usize;
        let mut load_resps = 0usize;
        let mut store_resps = 0usize;
        let mut pushes = 0usize;
        let mut acks = 0usize;
        let mut sizes = Randc::range(0, 3);

        ctx.wait_cycles(2).await;
        for _ in 0..ops {
            idx += 1;
            let la = *rng.pick(&pool);
            let choice = rng.dist(&[(32u64, 0u64), (22, 1), (14, 2), (10, 3), (12, 4), (10, 5)]);
            match choice {
                0 => {
                    // Cacheable load, hit or miss, optional refill push.
                    let size = 1u8 << sizes.next(&mut rng);
                    let off = (rng.range_u64(0, 64 / size as u64 - 1) * size as u64) as usize;
                    let want_refill = rng.bool_pct(50);
                    let hit = resident.contains_key(&la);
                    let line = resident.get(&la).map(|(l, _)| *l)
                        .unwrap_or_else(|| sh.mem_line(la));
                    let mut r = load_req(la + off as u64, size, idx, MEM_TYPE_CACHEABLE);
                    r.want_refill = want_refill;
                    expect_load(&ctx, &h, idx,
                        (extract(&line, off, size as usize), 0, false, DCACHE_BEAT_ZERO));
                    sh.op(if hit { "load_hit" } else { "load_miss" });
                    sh.access("load", "cacheable");
                    if want_refill {
                        expect_push(&ctx, &h, la, line);
                        sh.op(if hit { "push_refresh" } else { "push_refill" });
                        pushes += 1;
                    }
                    let mem_before = sh.mem_req.borrow().len();
                    send(&ctx, h.load_seqr.clone(), r).await;
                    load_resps += 1;
                    wait_load_resp(&ctx, &h, load_resps).await;
                    ctx.wait_cycles(6).await;
                    if hit {
                        check(&ctx, sh.mem_req.borrow().len() == mem_before,
                            "random hit must not fetch".into());
                    } else {
                        resident.insert(la, (line, false));
                    }
                    check(&ctx, sh.push.borrow().len() == pushes,
                        "push count must match want_refill demands".into());
                }
                1 => {
                    // Drain write, partial span or full line.
                    let full = rng.bool_pct(40);
                    let (mask, mut line) = if full {
                        (u64::MAX, line_seed(la ^ (idx as u64) << 6))
                    } else {
                        let off = rng.range_u64(0, 55) as usize;
                        let size = 1usize << sizes.next(&mut rng);
                        let data = rng.next_u64();
                        let mut l = CACHE_LINE_ZERO;
                        let mut m = 0u64;
                        for i in 0..size {
                            l[off + i] = (data >> (i * 8)) as u8;
                            m |= 1u64 << (off + i);
                        }
                        (m, l)
                    };
                    if full {
                        for b in line.iter_mut() {
                            *b = b.wrapping_add(idx as u8);
                        }
                    }
                    sh.op(if full { "store_drain_full" } else { "store_drain_partial" });
                    sh.access("store", "cacheable");
                    send(&ctx, h.store_seqr.clone(),
                        store_req(la, 64, 0, CBO_NONE, 0, MEM_TYPE_CACHEABLE, mask, line)).await;
                    ctx.wait_cycles(14).await;
                    let base = resident.get(&la).map(|(l, _)| *l)
                        .unwrap_or_else(|| sh.mem_line(la));
                    resident.insert(la, (overlay(&base, &line, mask), true));
                }
                2 => {
                    // Scalar ordered store or full CBO.ZERO.
                    if rng.bool_pct(30) {
                        expect_store(&ctx, &h, idx, 0);
                        sh.op("store_zero");
                        sh.access("store", "cacheable");
                        send(&ctx, h.store_seqr.clone(),
                            store_req(la, 64, 0, CBO_ZERO, idx, MEM_TYPE_CACHEABLE, 0, CACHE_LINE_ZERO)).await;
                        store_resps += 1;
                        wait_store_resp(&ctx, &h, store_resps).await;
                        resident.insert(la, (CACHE_LINE_ZERO, true));
                    } else {
                        let size = 1u8 << sizes.next(&mut rng);
                        let off = (rng.range_u64(0, 64 / size as u64 - 1) * size as u64) as usize;
                        let data = rng.next_u64();
                        let hit = resident.contains_key(&la);
                        expect_store(&ctx, &h, idx, 0);
                        sh.op(if hit { "store_scalar_hit" } else { "store_scalar_miss" });
                        sh.access("store", "cacheable");
                        send(&ctx, h.store_seqr.clone(),
                            store_req(la + off as u64, size, data, CBO_NONE, idx,
                                MEM_TYPE_CACHEABLE, 0, CACHE_LINE_ZERO)).await;
                        store_resps += 1;
                        wait_store_resp(&ctx, &h, store_resps).await;
                        ctx.wait_cycles(4).await;
                        let base = resident.get(&la).map(|(l, _)| *l)
                            .unwrap_or_else(|| sh.mem_line(la));
                        let mut line = base;
                        for i in 0..size as usize {
                            line[off + i] = (data >> (i * 8)) as u8;
                        }
                        resident.insert(la, (line, true));
                    }
                }
                3 => {
                    // NC load/store exact against the byte model.
                    let size = 1u8 << sizes.next(&mut rng);
                    let off = (rng.range_u64(0, 64 / size as u64 - 1) * size as u64) as usize;
                    if rng.bool_pct(50) {
                        let line = sh.mem_line(la);
                        expect_load(&ctx, &h, idx,
                            (extract(&line, off, size as usize), 0, false, DCACHE_BEAT_ZERO));
                        sh.op("load_nc");
                        sh.access("load", "nc");
                        send(&ctx, h.load_seqr.clone(),
                            load_req(la + off as u64, size, idx, MEM_TYPE_NC)).await;
                        load_resps += 1;
                        wait_load_resp(&ctx, &h, load_resps).await;
                    } else {
                        expect_store(&ctx, &h, idx, 0);
                        sh.op("store_nc");
                        sh.access("store", "nc");
                        send(&ctx, h.store_seqr.clone(),
                            store_req(la + off as u64, size, rng.next_u64(), CBO_NONE, idx,
                                MEM_TYPE_NC, 0, CACHE_LINE_ZERO)).await;
                        store_resps += 1;
                        wait_store_resp(&ctx, &h, store_resps).await;
                        ctx.wait_cycles(4).await;
                    }
                }
                4 => {
                    // CacheCtrl maintenance (INVAL only when clean in
                    // the random model; dirty INVAL is a spec probe).
                    let dirty = resident.get(&la).map(|(_, d)| *d).unwrap_or(false);
                    let op = if dirty {
                        *rng.pick(&[CBO_CLEAN, CBO_FLUSH])
                    } else {
                        *rng.pick(&[CBO_INVAL, CBO_CLEAN, CBO_FLUSH])
                    };
                    let tag = (idx & 0xFFFF) as u16;
                    sh.ack_board.borrow_mut().write_expected(&ctx, tag);
                    sh.op(match op {
                        CBO_INVAL => "cbo_inval",
                        CBO_CLEAN => "cbo_clean",
                        _ => "cbo_flush",
                    });
                    if dirty {
                        sh.op("wb_maint");
                    }
                    send(&ctx, h.ctrl_seqr.clone(), CacheCtrlCmd { space: 0, op, line_addr: la, tag }).await;
                    acks += 1;
                    let sh2 = sh.clone();
                    wait_until(&ctx, "random ack", 400,
                        move || sh2.ack.borrow().len() >= acks).await;
                    ctx.wait_cycles(6).await;
                    match op {
                        CBO_INVAL | CBO_FLUSH => {
                            resident.remove(&la);
                        }
                        _ => {
                            if let Some((line, _)) = resident.get(&la).copied() {
                                resident.insert(la, (line, false));
                            }
                        }
                    }
                }
                _ => {
                    // Bank-mapped cacheable load.
                    let bm = bank_map(&[(0, 0), (1, 1), (2, 2), (3, 3)]);
                    let line = resident.get(&la).map(|(l, _)| *l)
                        .unwrap_or_else(|| sh.mem_line(la));
                    let mut r = load_req(la, 16, idx, MEM_TYPE_CACHEABLE);
                    r.use_bank_map = true;
                    r.bank_map = bm;
                    expect_load(&ctx, &h, idx,
                        (extract(&line, 0, 16), 0, false, beat_of(&line, &bm)));
                    sh.op("load_bankmap");
                    sh.access("load", "bankmap");
                    send(&ctx, h.load_seqr.clone(), r).await;
                    load_resps += 1;
                    wait_load_resp(&ctx, &h, load_resps).await;
                    ctx.wait_cycles(6).await;
                    resident.entry(la).or_insert((line, false));
                }
            }
        }
        ctx.wait_cycles(10).await;
    })
}


// ---------------------------------------------------------------- V1 orthogonal + mem board
/// All 12 access x memclass x outcome combinations, excl/form axes,
/// and the comparator memory-request scoreboard with writeback
/// payload checking (every memory request is expected, in order).
/// Manual peer so fault outcomes are deterministic. Exclusive
/// `exok=1` appears only where the peer monitor explicitly grants
/// it (6.3); cacheable excl performs no monitor operation.
fn orthogonal_crosses(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let sh = h.shared.clone();
        sh.mem_board_on.set(true);
        sh.op("wb_payload_checked");
        ctx.wait_cycles(2).await;
        let mut lr = 0usize;
        let mut sr = 0usize;
        let mut mr = 0usize;

        // load cacheable ok (miss + refill push)
        let mut l = load_req(0x2000, 4, 1, MEM_TYPE_CACHEABLE);
        l.want_refill = true;
        note(&h, true, 1, MEM_TYPE_CACHEABLE, false, "scalar");
        expect_load(&ctx, &h, 1, (extract(&line_seed(0x2000), 0, 4), 0, false, DCACHE_BEAT_ZERO));
        expect_push(&ctx, &h, 0x2000, line_seed(0x2000));
        expect_mem(&ctx, &h, (0x2000, false, 64, MEM_TYPE_CACHEABLE, None));
        send(&ctx, h.load_seqr.clone(), l).await;
        mr += 1;
        let req = wait_mem_req(&ctx, &h, mr).await;
        mem_respond(&ctx, &h, req, line_seed(0x2000), false).await;
        lr += 1;
        wait_load_resp(&ctx, &h, lr).await;

        // load cacheable fault, then retry ok
        for (idx, err) in [(2usize, true), (3, false)] {
            note(&h, true, idx, MEM_TYPE_CACHEABLE, false, "scalar");
            expect_load(&ctx, &h, idx,
                if err { (0, 1, false, DCACHE_BEAT_ZERO) }
                else { (extract(&line_seed(0x2040), 0, 4), 0, false, DCACHE_BEAT_ZERO) });
            expect_mem(&ctx, &h, (0x2040, false, 64, MEM_TYPE_CACHEABLE, None));
            send(&ctx, h.load_seqr.clone(), load_req(0x2040, 4, idx, MEM_TYPE_CACHEABLE)).await;
            mr += 1;
            let req = wait_mem_req(&ctx, &h, mr).await;
            mem_respond(&ctx, &h, req, line_seed(0x2040), err).await;
            lr += 1;
            wait_load_resp(&ctx, &h, lr).await;
        }

        // bankmap form + excl axis, cacheable hits
        let bm = bank_map(&[(0, 0), (1, 1), (2, 2)]);
        let mut l = load_req(0x2000, 16, 14, MEM_TYPE_CACHEABLE);
        l.use_bank_map = true;
        l.bank_map = bm;
        note(&h, true, 14, MEM_TYPE_CACHEABLE, false, "bankmap");
        expect_load(&ctx, &h, 14,
            (extract(&line_seed(0x2000), 0, 16), 0, false, beat_of(&line_seed(0x2000), &bm)));
        send(&ctx, h.load_seqr.clone(), l).await;
        lr += 1;
        wait_load_resp(&ctx, &h, lr).await;

        let mut l = load_req(0x2004, 4, 15, MEM_TYPE_CACHEABLE);
        l.excl = true;
        note(&h, true, 15, MEM_TYPE_CACHEABLE, true, "scalar");
        expect_load(&ctx, &h, 15, (extract(&line_seed(0x2000), 4, 4), 0, false, DCACHE_BEAT_ZERO));
        send(&ctx, h.load_seqr.clone(), l).await;
        lr += 1;
        wait_load_resp(&ctx, &h, lr).await;

        // store cacheable ok (scalar hit), then fault (scalar miss fill)
        note(&h, false, 8, MEM_TYPE_CACHEABLE, false, "scalar");
        expect_store(&ctx, &h, 8, 0);
        send(&ctx, h.store_seqr.clone(),
            store_req(0x2008, 2, 0x1234, CBO_NONE, 8, MEM_TYPE_CACHEABLE, 0, CACHE_LINE_ZERO)).await;
        sr += 1;
        wait_store_resp(&ctx, &h, sr).await;

        note(&h, false, 9, MEM_TYPE_CACHEABLE, false, "scalar");
        expect_store(&ctx, &h, 9, 1);
        expect_mem(&ctx, &h, (0x2080, false, 64, MEM_TYPE_CACHEABLE, None));
        send(&ctx, h.store_seqr.clone(),
            store_req(0x2084, 4, 0x77, CBO_NONE, 9, MEM_TYPE_CACHEABLE, 0, CACHE_LINE_ZERO)).await;
        mr += 1;
        let req = wait_mem_req(&ctx, &h, mr).await;
        mem_respond(&ctx, &h, req, CACHE_LINE_ZERO, true).await;
        sr += 1;
        wait_store_resp(&ctx, &h, sr).await;

        // NC / IO loads ok + fault (peer error), exact transfers
        for (idx, addr, mem, err) in [
            (4usize, 0x3004u64, MEM_TYPE_NC, false),
            (5, 0x3008, MEM_TYPE_NC, true),
            (6, 0x3010, MEM_TYPE_IO, false),
            (7, 0x3014, MEM_TYPE_IO, true),
        ] {
            note(&h, true, idx, mem, false, "scalar");
            expect_load(&ctx, &h, idx,
                if err { (0, 1, false, DCACHE_BEAT_ZERO) }
                else { (0x1122_3344, 0, false, DCACHE_BEAT_ZERO) });
            expect_mem(&ctx, &h, (addr, false, 4, mem, None));
            send(&ctx, h.load_seqr.clone(), load_req(addr, 4, idx, mem)).await;
            mr += 1;
            let req = wait_mem_req(&ctx, &h, mr).await;
            let mut data = CACHE_LINE_ZERO;
            data[0..4].copy_from_slice(&[0x44, 0x33, 0x22, 0x11]);
            mem_respond(&ctx, &h, req, data, err).await;
            lr += 1;
            wait_load_resp(&ctx, &h, lr).await;
        }

        // NC / IO stores ok + fault, payload-checked exact writes
        for (idx, addr, mem, err) in [
            (10usize, 0x3020u64, MEM_TYPE_NC, false),
            (11, 0x3024, MEM_TYPE_NC, true),
            (12, 0x3028, MEM_TYPE_IO, false),
            (13, 0x302C, MEM_TYPE_IO, true),
        ] {
            note(&h, false, idx, mem, false, "scalar");
            expect_store(&ctx, &h, idx, if err { 1 } else { 0 });
            let mut payload = CACHE_LINE_ZERO;
            payload[0..4].copy_from_slice(&0xAABB_CCDDu32.to_le_bytes());
            expect_mem(&ctx, &h, (addr, true, 4, mem, Some(payload)));
            send(&ctx, h.store_seqr.clone(),
                store_req(addr, 4, 0xAABB_CCDD, CBO_NONE, idx, mem, 0, CACHE_LINE_ZERO)).await;
            mr += 1;
            let req = wait_mem_req(&ctx, &h, mr).await;
            mem_respond(&ctx, &h, req, CACHE_LINE_ZERO, err).await;
            sr += 1;
            wait_store_resp(&ctx, &h, sr).await;
        }

        // excl NC load (LR): PL2 forwards the exclusive form and
        // relays the monitor grant in exok (6.3).
        let mut l = load_req(0x3030, 4, 16, MEM_TYPE_NC);
        l.excl = true;
        note(&h, true, 16, MEM_TYPE_NC, true, "scalar");
        expect_load(&ctx, &h, 16, (0x1122_3344, 0, true, DCACHE_BEAT_ZERO));
        expect_mem(&ctx, &h, (0x3030, false, 4, MEM_TYPE_NC, None));
        send(&ctx, h.load_seqr.clone(), l).await;
        mr += 1;
        let req = wait_mem_req(&ctx, &h, mr).await;
        check(&ctx, req.excl && !req.is_write,
            "NC LR must reach the monitor in exclusive form".into());
        let mut data = CACHE_LINE_ZERO;
        data[0..4].copy_from_slice(&[0x44, 0x33, 0x22, 0x11]);
        mem_respond_exok(&ctx, &h, req, data, false, true).await;
        lr += 1;
        wait_load_resp(&ctx, &h, lr).await;

        // excl NC stores (SC): granted verdict relays exok=1; a lost
        // reservation relays exok=0 with fault=0 (distinct outcomes).
        for (idx, addr, grant) in [(18usize, 0x3030u64, true), (19, 0x3034, false)] {
            note(&h, false, idx, MEM_TYPE_NC, false, "scalar");
            expect_store(&ctx, &h, idx, 0);
            let mut payload = CACHE_LINE_ZERO;
            payload[0..4].copy_from_slice(&0x5566_7788u32.to_le_bytes());
            expect_mem(&ctx, &h, (addr, true, 4, MEM_TYPE_NC, Some(payload)));
            let mut st = store_req(addr, 4, 0x5566_7788, CBO_NONE, idx,
                MEM_TYPE_NC, 0, CACHE_LINE_ZERO);
            st.excl = true;
            send(&ctx, h.store_seqr.clone(), st).await;
            mr += 1;
            let req = wait_mem_req(&ctx, &h, mr).await;
            check(&ctx, req.excl && req.is_write,
                "NC SC must reach the monitor in exclusive form".into());
            mem_respond_exok(&ctx, &h, req, CACHE_LINE_ZERO, false, grant).await;
            sr += 1;
            wait_store_resp(&ctx, &h, sr).await;
            let resp = *sh.store_resp.borrow().last().expect("store resp");
            check(&ctx, resp.idx == idx && resp.exok == grant && resp.fault == 0,
                format!("SC verdict relay: idx {idx} grant {grant} resp {resp:?}"));
        }

        // drain form (no response: stimulus-side sample after peek)
        let drain_line = line_seed(0x20C0);
        send(&ctx, h.store_seqr.clone(),
            store_req(0x20C0, 64, 0, CBO_NONE, 0, MEM_TYPE_CACHEABLE, u64::MAX, drain_line)).await;
        ctx.wait_cycles(8).await;
        check(&ctx, h.dut.borrow().peek_fresh(0x20C0)
                .map(|(d, _)| d == drain_line).unwrap_or(false),
            "drain line must be resident before form sample".into());
        sh.coverage.borrow_mut().sample_txn("store", "cacheable", "plain", "drain", "ok");

        // ZERO form
        note(&h, false, 17, MEM_TYPE_CACHEABLE, false, "zero");
        expect_store(&ctx, &h, 17, 0);
        send(&ctx, h.store_seqr.clone(),
            store_req(0x2100, 64, 0, CBO_ZERO, 17, MEM_TYPE_CACHEABLE, 0, CACHE_LINE_ZERO)).await;
        sr += 1;
        wait_store_resp(&ctx, &h, sr).await;

        // CBO flush of dirty drain line: WB payload checked, ack after
        note(&h, false, 0x51, MEM_TYPE_CACHEABLE, false, "cbo");
        sh.ack_board.borrow_mut().write_expected(&ctx, 0x51);
        expect_mem(&ctx, &h, (0x20C0, true, 64, MEM_TYPE_CACHEABLE, Some(drain_line)));
        send(&ctx, h.ctrl_seqr.clone(),
            CacheCtrlCmd { space: 0, op: CBO_FLUSH, line_addr: 0x20C0, tag: 0x51 }).await;
        mr += 1;
        let req = wait_mem_req(&ctx, &h, mr).await;
        check(&ctx, sh.ack.borrow().is_empty(), "ack must wait for WB completion".into());
        mem_respond(&ctx, &h, req, CACHE_LINE_ZERO, false).await;
        let sh2 = sh.clone();
        wait_until(&ctx, "flush ack", 100, move || sh2.ack.borrow().len() >= 1).await;

        // reload after flush (ack -> mem_read), data from memory model
        note(&h, true, 20, MEM_TYPE_CACHEABLE, false, "scalar");
        expect_load(&ctx, &h, 20, (extract(&drain_line, 0, 4), 0, false, DCACHE_BEAT_ZERO));
        expect_mem(&ctx, &h, (0x20C0, false, 64, MEM_TYPE_CACHEABLE, None));
        send(&ctx, h.load_seqr.clone(), load_req(0x20C0, 4, 20, MEM_TYPE_CACHEABLE)).await;
        mr += 1;
        let req = wait_mem_req(&ctx, &h, mr).await;
        mem_respond(&ctx, &h, req, sh.mem_line(0x20C0), false).await;
        lr += 1;
        wait_load_resp(&ctx, &h, lr).await;

        // CBO clean of dirty ZERO line: WB payload is the zero line,
        // ack, then a hit (ack -> load_ok)
        note(&h, false, 0x52, MEM_TYPE_CACHEABLE, false, "cbo");
        sh.ack_board.borrow_mut().write_expected(&ctx, 0x52);
        expect_mem(&ctx, &h, (0x2100, true, 64, MEM_TYPE_CACHEABLE, Some(CACHE_LINE_ZERO)));
        send(&ctx, h.ctrl_seqr.clone(),
            CacheCtrlCmd { space: 0, op: CBO_CLEAN, line_addr: 0x2100, tag: 0x52 }).await;
        mr += 1;
        let req = wait_mem_req(&ctx, &h, mr).await;
        mem_respond(&ctx, &h, req, CACHE_LINE_ZERO, false).await;
        let sh2 = sh.clone();
        wait_until(&ctx, "clean ack", 100, move || sh2.ack.borrow().len() >= 2).await;
        note(&h, true, 21, MEM_TYPE_CACHEABLE, false, "scalar");
        expect_load(&ctx, &h, 21, (0, 0, false, DCACHE_BEAT_ZERO));
        send(&ctx, h.load_seqr.clone(), load_req(0x2100, 4, 21, MEM_TYPE_CACHEABLE)).await;
        lr += 1;
        wait_load_resp(&ctx, &h, lr).await;

        // want_refill hit push + following hit (push transitions)
        let mut l = load_req(0x2100, 4, 22, MEM_TYPE_CACHEABLE);
        l.want_refill = true;
        note(&h, true, 22, MEM_TYPE_CACHEABLE, false, "scalar");
        expect_load(&ctx, &h, 22, (0, 0, false, DCACHE_BEAT_ZERO));
        expect_push(&ctx, &h, 0x2100, CACHE_LINE_ZERO);
        send(&ctx, h.load_seqr.clone(), l).await;
        lr += 1;
        wait_load_resp(&ctx, &h, lr).await;
        ctx.wait_cycles(6).await;
        note(&h, true, 23, MEM_TYPE_CACHEABLE, false, "scalar");
        expect_load(&ctx, &h, 23, (0, 0, false, DCACHE_BEAT_ZERO));
        send(&ctx, h.load_seqr.clone(), load_req(0x2100, 4, 23, MEM_TYPE_CACHEABLE)).await;
        lr += 1;
        wait_load_resp(&ctx, &h, lr).await;
        ctx.wait_cycles(8).await;

        // Exactly-once counters for every port.
        check(&ctx, sh.load_resp.borrow().len() == lr,
            format!("load resp exactly-once: {} vs {lr}", sh.load_resp.borrow().len()));
        check(&ctx, sh.store_resp.borrow().len() == sr,
            format!("store resp exactly-once: {} vs {sr}", sh.store_resp.borrow().len()));
        check(&ctx, sh.push.borrow().len() == 2,
            format!("push exactly-once: {}", sh.push.borrow().len()));
        check(&ctx, sh.ack.borrow().len() == 2,
            format!("ack exactly-once: {}", sh.ack.borrow().len()));
        check(&ctx, sh.mem_req.borrow().len() == mr,
            format!("mem req exactly-once: {} vs {mr}", sh.mem_req.borrow().len()));
        check(&ctx, sh.mem_outstanding.get() == 0, "no mem req left outstanding".into());
    })
}

// ---------------------------------------------------------------- V2/V3 sink stalls, all ports
/// Stall each output sink in turn: nothing is delivered while
/// stalled, and after release exactly one item with the expected
/// payload arrives (scoreboards). The held ready/valid payload
/// itself is not tap-observable; acceptance payload + exactly-once
/// is the checkable form of payload stability here.
fn sink_stalls_all_ports(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let sh = h.shared.clone();
        sh.op("sink_stall_ports");
        ctx.wait_cycles(2).await;
        let line = line_seed(0x2000);
        send(&ctx, h.store_seqr.clone(),
            store_req(0x2000, 64, 0, CBO_NONE, 0, MEM_TYPE_CACHEABLE, u64::MAX, line)).await;
        ctx.wait_cycles(8).await;

        // load_resp stall
        h.load_resp_sink.borrow_mut().stall = true;
        note(&h, true, 1, MEM_TYPE_CACHEABLE, false, "scalar");
        expect_load(&ctx, &h, 1, (extract(&line, 0, 4), 0, false, DCACHE_BEAT_ZERO));
        send_async(&ctx, h.load_seqr.clone(), load_req(0x2000, 4, 1, MEM_TYPE_CACHEABLE));
        ctx.wait_cycles(12).await;
        check(&ctx, sh.load_resp.borrow().is_empty()
                && h.load_resp_sink.borrow().len == 0,
            "stalled load_resp sink must receive nothing".into());
        h.load_resp_sink.borrow_mut().stall = false;
        wait_load_resp(&ctx, &h, 1).await;
        ctx.wait_cycles(6).await;
        check(&ctx, sh.load_resp.borrow().len() == 1,
            "load resp exactly once after stall release".into());

        // push stall (load resp may proceed; push held)
        h.push_sink.borrow_mut().stall = true;
        let mut l = load_req(0x2004, 4, 2, MEM_TYPE_CACHEABLE);
        l.want_refill = true;
        note(&h, true, 2, MEM_TYPE_CACHEABLE, false, "scalar");
        expect_load(&ctx, &h, 2, (extract(&line, 4, 4), 0, false, DCACHE_BEAT_ZERO));
        expect_push(&ctx, &h, 0x2000, line);
        send_async(&ctx, h.load_seqr.clone(), l);
        ctx.wait_cycles(14).await;
        check(&ctx, sh.push.borrow().is_empty() && h.push_sink.borrow().len == 0,
            "stalled push sink must receive nothing".into());
        h.push_sink.borrow_mut().stall = false;
        let sh2 = sh.clone();
        wait_until(&ctx, "push after release", 100,
            move || sh2.push.borrow().len() >= 1).await;
        ctx.wait_cycles(6).await;
        check(&ctx, sh.push.borrow().len() == 1,
            "push exactly once after stall release".into());
        wait_load_resp(&ctx, &h, 2).await;

        // store_resp stall
        h.store_resp_sink.borrow_mut().stall = true;
        note(&h, false, 3, MEM_TYPE_CACHEABLE, false, "scalar");
        expect_store(&ctx, &h, 3, 0);
        send_async(&ctx, h.store_seqr.clone(),
            store_req(0x2008, 2, 0x1234, CBO_NONE, 3, MEM_TYPE_CACHEABLE, 0, CACHE_LINE_ZERO));
        ctx.wait_cycles(12).await;
        check(&ctx, sh.store_resp.borrow().is_empty()
                && h.store_resp_sink.borrow().len == 0,
            "stalled store_resp sink must receive nothing".into());
        h.store_resp_sink.borrow_mut().stall = false;
        wait_store_resp(&ctx, &h, 1).await;
        ctx.wait_cycles(6).await;
        check(&ctx, sh.store_resp.borrow().len() == 1,
            "store resp exactly once after stall release".into());

        // mem_req stall: fill request held at the sink
        h.mem_req_sink.borrow_mut().stall = true;
        note(&h, true, 4, MEM_TYPE_CACHEABLE, false, "scalar");
        expect_load(&ctx, &h, 4, (extract(&line_seed(0x2100), 0, 4), 0, false, DCACHE_BEAT_ZERO));
        send_async(&ctx, h.load_seqr.clone(), load_req(0x2100, 4, 4, MEM_TYPE_CACHEABLE));
        ctx.wait_cycles(12).await;
        check(&ctx, sh.mem_req.borrow().is_empty() && h.mem_req_sink.borrow().len == 0,
            "stalled mem_req sink must receive nothing".into());
        h.mem_req_sink.borrow_mut().stall = false;
        let req = wait_mem_req(&ctx, &h, 1).await;
        check(&ctx, req.paddr == 0x2100 && req.size == 64 && !req.is_write,
            "held fill request payload must survive the stall".into());
        mem_respond(&ctx, &h, req, line_seed(0x2100), false).await;
        wait_load_resp(&ctx, &h, 3).await;
        ctx.wait_cycles(6).await;
        check(&ctx, sh.mem_req.borrow().len() == 1,
            "mem req exactly once after stall release".into());

        // ack stall: flush WB completes, ack held
        h.ack_sink.borrow_mut().stall = true;
        note(&h, false, 7, MEM_TYPE_CACHEABLE, false, "cbo");
        sh.ack_board.borrow_mut().write_expected(&ctx, 7);
        send_async(&ctx, h.ctrl_seqr.clone(),
            CacheCtrlCmd { space: 0, op: CBO_FLUSH, line_addr: 0x2000, tag: 7 });
        let req = wait_mem_req(&ctx, &h, 2).await;
        check(&ctx, req.is_write && req.paddr == 0x2000,
            "flush of dirty line must write back before ack".into());
        mem_respond(&ctx, &h, req, CACHE_LINE_ZERO, false).await;
        ctx.wait_cycles(12).await;
        check(&ctx, sh.ack.borrow().is_empty() && h.ack_sink.borrow().len == 0,
            "stalled ack sink must receive nothing".into());
        h.ack_sink.borrow_mut().stall = false;
        let sh2 = sh.clone();
        wait_until(&ctx, "ack after release", 100,
            move || sh2.ack.borrow().len() >= 1).await;
        ctx.wait_cycles(6).await;
        check(&ctx, sh.ack.borrow().len() == 1,
            "ack exactly once after stall release".into());
        check(&ctx, sh.mem_outstanding.get() == 0, "no mem req left outstanding".into());
    })
}

/// require_closure gate probe: a run that does not close coverage
/// must fail in env check when the gate is armed.
fn closure_gate_probe(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        h.shared.require_closure.set(true);
        ctx.wait_cycles(2).await;
        note(&h, true, 1, MEM_TYPE_NC, false, "scalar");
        expect_load(&ctx, &h, 1, (0x1122_3344, 0, false, DCACHE_BEAT_ZERO));
        send(&ctx, h.load_seqr.clone(), load_req(0x3004, 4, 1, MEM_TYPE_NC)).await;
        let req = wait_mem_req(&ctx, &h, 1).await;
        let mut data = CACHE_LINE_ZERO;
        data[0..4].copy_from_slice(&[0x44, 0x33, 0x22, 0x11]);
        mem_respond(&ctx, &h, req, data, false).await;
        wait_load_resp(&ctx, &h, 1).await;
        ctx.wait_cycles(4).await;
    })
}


// ---------------------------------------------------------------- V2 random breadth
/// Evicting pool (24 lines, 4 sets x 2 ways = 8 resident max),
/// concurrent NC/cacheable bursts, peer fault injection, unaligned
/// accesses, excl/NC/IO/ZERO/maint in the mix, behind the reactive
/// responder with seeded delay. Model: logical line contents
/// (invariant under eviction/writeback) + byte memory model for the
/// NC region; final flush-all + NC readback proves writeback
/// payloads reached memory. Cacheable excl performs no monitor
/// operation, so exok is clear (6.3).
fn random_breadth(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let sh = h.shared.clone();
        sh.op("evicting_random");
        let mut rng = ctx.rng("pl2_random_breadth");
        let ops = ctx.knob_u64("ops", 160);
        let mut pool: Vec<u64> = Vec::new();
        for tag in 0..6u64 {
            for set in 0..4u64 {
                pool.push(0x2000 + tag * 0x100 + set * 0x40);
            }
        }
        check(&ctx, pool.len() > 8, "pool must exceed resident capacity".into());
        let mut logical: HashMap<u64, CacheLineBytes> =
            pool.iter().map(|&la| (la, sh.mem_line(la))).collect();
        let mut idx = 5000usize;
        let mut lr = 0usize;
        let mut sr = 0usize;
        let mut pushes = 0usize;
        let mut acks = 0usize;
        let mut sizes = Randc::range(0, 3);

        ctx.wait_cycles(2).await;
        for _ in 0..ops {
            idx += 1;
            let la = *rng.pick(&pool);
            let choice = rng.dist(&[(30u64, 0u64), (18, 1), (14, 2), (8, 3),
                                    (14, 4), (8, 5), (4, 6), (4, 7)]);
            match choice {
                0 => {
                    // Cacheable load: unaligned/excl/bankmap variants.
                    let line = logical[&la];
                    if rng.bool_pct(10) {
                        let bm = bank_map(&[(0, 0), (1, 1), (2, 2), (3, 3)]);
                        let mut r = load_req(la, 16, idx, MEM_TYPE_CACHEABLE);
                        r.use_bank_map = true;
                        r.bank_map = bm;
                        note(&h, true, idx, MEM_TYPE_CACHEABLE, false, "bankmap");
                        expect_load(&ctx, &h, idx,
                            (extract(&line, 0, 16), 0, false, beat_of(&line, &bm)));
                        sh.op("load_bankmap");
                        send(&ctx, h.load_seqr.clone(), r).await;
                    } else {
                        let size = 1u8 << sizes.next(&mut rng);
                        let off = rng.range_u64(0, 64 - size as u64) as usize;
                        if off % size as usize != 0 {
                            sh.op("unaligned_access");
                        }
                        let excl = rng.bool_pct(15);
                        let want_refill = rng.bool_pct(40);
                        let mut r = load_req(la + off as u64, size, idx, MEM_TYPE_CACHEABLE);
                        r.excl = excl;
                        r.want_refill = want_refill;
                        note(&h, true, idx, MEM_TYPE_CACHEABLE, excl, "scalar");
                        expect_load(&ctx, &h, idx,
                            (extract(&line, off, size as usize), 0, false, DCACHE_BEAT_ZERO));
                        if excl {
                            sh.op("load_excl");
                        }
                        if want_refill {
                            expect_push(&ctx, &h, la, line);
                            pushes += 1;
                        }
                        send(&ctx, h.load_seqr.clone(), r).await;
                    }
                    lr += 1;
                    wait_load_resp(&ctx, &h, lr).await;
                    ctx.wait_cycles(8).await;
                    check(&ctx, sh.push.borrow().len() == pushes,
                        format!("push exactly-once {} vs {pushes}", sh.push.borrow().len()));
                }
                1 => {
                    // Scalar cacheable store, unaligned allowed.
                    let size = 1u8 << sizes.next(&mut rng);
                    let off = rng.range_u64(0, 64 - size as u64) as usize;
                    if off % size as usize != 0 {
                        sh.op("unaligned_access");
                    }
                    let data = rng.next_u64();
                    note(&h, false, idx, MEM_TYPE_CACHEABLE, false, "scalar");
                    expect_store(&ctx, &h, idx, 0);
                    send(&ctx, h.store_seqr.clone(),
                        store_req(la + off as u64, size, data, CBO_NONE, idx,
                            MEM_TYPE_CACHEABLE, 0, CACHE_LINE_ZERO)).await;
                    sr += 1;
                    wait_store_resp(&ctx, &h, sr).await;
                    let line = logical.get_mut(&la).unwrap();
                    for i in 0..size as usize {
                        line[off + i] = (data >> (i * 8)) as u8;
                    }
                }
                2 => {
                    // Drain write partial/full (no response).
                    let full = rng.bool_pct(40);
                    let (mask, mut line) = if full {
                        (u64::MAX, line_seed(la ^ (idx as u64) << 6))
                    } else {
                        let off = rng.range_u64(0, 55) as usize;
                        let size = 1usize << sizes.next(&mut rng);
                        let data = rng.next_u64();
                        let mut l = CACHE_LINE_ZERO;
                        let mut m = 0u64;
                        for i in 0..size {
                            l[off + i] = (data >> (i * 8)) as u8;
                            m |= 1u64 << (off + i);
                        }
                        (m, l)
                    };
                    if full {
                        for b in line.iter_mut() {
                            *b = b.wrapping_add(idx as u8);
                        }
                    }
                    sh.op(if full { "store_drain_full" } else { "store_drain_partial" });
                    send(&ctx, h.store_seqr.clone(),
                        store_req(la, 64, 0, CBO_NONE, 0, MEM_TYPE_CACHEABLE, mask, line)).await;
                    ctx.wait_cycles(22).await;
                    let base = logical[&la];
                    logical.insert(la, overlay(&base, &line, mask));
                    // No drain response exists; stimulus-side sample.
                    sh.coverage.borrow_mut()
                        .sample_txn("store", "cacheable", "plain", "drain", "ok");
                }
                3 => {
                    // CBO.ZERO full or partial span.
                    let span = *rng.pick(&[16u64, 32, 64]);
                    let off = (rng.range_u64(0, 64 / span - 1) * span) as usize;
                    if span < 64 {
                        sh.op("partial_zero_span");
                    }
                    sh.op("store_zero");
                    note(&h, false, idx, MEM_TYPE_CACHEABLE, false, "zero");
                    expect_store(&ctx, &h, idx, 0);
                    send(&ctx, h.store_seqr.clone(),
                        store_req(la + off as u64, span as u8, 0, CBO_ZERO, idx,
                            MEM_TYPE_CACHEABLE, 0, CACHE_LINE_ZERO)).await;
                    sr += 1;
                    wait_store_resp(&ctx, &h, sr).await;
                    let line = logical.get_mut(&la).unwrap();
                    for i in 0..span as usize {
                        line[off + i] = 0;
                    }
                }
                4 => {
                    // NC/IO exact load/store in the NC region.
                    let mem = if rng.bool_pct(30) { MEM_TYPE_IO } else { MEM_TYPE_NC };
                    let size = 1u8 << sizes.next(&mut rng);
                    let off = rng.range_u64(0, 64 - size as u64);
                    let addr = 0x8000 + rng.range_u64(0, 7) * 64 + off;
                    if off % size as u64 != 0 {
                        sh.op("unaligned_access");
                    }
                    if rng.bool_pct(50) {
                        let mut exp = 0u64;
                        for i in 0..size as u64 {
                            exp |= (sh.mem_byte(addr + i) as u64) << (i * 8);
                        }
                        note(&h, true, idx, mem, false, "scalar");
                        expect_load(&ctx, &h, idx, (exp, 0, false, DCACHE_BEAT_ZERO));
                        sh.op(if mem == MEM_TYPE_IO { "load_io" } else { "load_nc" });
                        send(&ctx, h.load_seqr.clone(), load_req(addr, size, idx, mem)).await;
                        lr += 1;
                        wait_load_resp(&ctx, &h, lr).await;
                    } else {
                        note(&h, false, idx, mem, false, "scalar");
                        expect_store(&ctx, &h, idx, 0);
                        sh.op("store_nc");
                        send(&ctx, h.store_seqr.clone(),
                            store_req(addr, size, rng.next_u64(), CBO_NONE, idx,
                                mem, 0, CACHE_LINE_ZERO)).await;
                        sr += 1;
                        wait_store_resp(&ctx, &h, sr).await;
                        ctx.wait_cycles(4).await;
                    }
                }
                5 => {
                    // Maintenance any dirty state (dirty INVAL flushes).
                    let op = *rng.pick(&[CBO_INVAL, CBO_CLEAN, CBO_FLUSH]);
                    let tag = (idx & 0xFFFF) as u16;
                    note(&h, false, tag as usize, MEM_TYPE_CACHEABLE, false, "cbo");
                    sh.ack_board.borrow_mut().write_expected(&ctx, tag);
                    sh.op(match op {
                        CBO_INVAL => "cbo_inval",
                        CBO_CLEAN => "cbo_clean",
                        _ => "cbo_flush",
                    });
                    send(&ctx, h.ctrl_seqr.clone(),
                        CacheCtrlCmd { space: 0, op, line_addr: la, tag }).await;
                    acks += 1;
                    let sh2 = sh.clone();
                    wait_until(&ctx, "breadth ack", 600,
                        move || sh2.ack.borrow().len() >= acks).await;
                    ctx.wait_cycles(6).await;
                }
                6 => {
                    // Peer fault injection: fill fault + retry, or NC fault.
                    sh.op("nc_peer_fault");
                    if rng.bool_pct(50) {
                        // Force a miss, fault the fill, then retry.
                        idx += 1;
                        let tag = (idx & 0xFFFF) as u16;
                        note(&h, false, tag as usize, MEM_TYPE_CACHEABLE, false, "cbo");
                        sh.ack_board.borrow_mut().write_expected(&ctx, tag);
                        send(&ctx, h.ctrl_seqr.clone(),
                            CacheCtrlCmd { space: 0, op: CBO_INVAL, line_addr: la, tag }).await;
                        acks += 1;
                        let sh2 = sh.clone();
                        wait_until(&ctx, "fault-setup ack", 600,
                            move || sh2.ack.borrow().len() >= acks).await;
                        ctx.wait_cycles(6).await;
                        sh.peer_fault_addrs.borrow_mut().insert(la);
                        idx += 1;
                        let mut r = load_req(la, 4, idx, MEM_TYPE_CACHEABLE);
                        r.want_refill = true;
                        note(&h, true, idx, MEM_TYPE_CACHEABLE, false, "scalar");
                        expect_load(&ctx, &h, idx, (0, 1, false, DCACHE_BEAT_ZERO));
                        sh.op("fill_fault");
                        send(&ctx, h.load_seqr.clone(), r).await;
                        lr += 1;
                        wait_load_resp(&ctx, &h, lr).await;
                        ctx.wait_cycles(8).await;
                        check(&ctx, sh.push.borrow().len() == pushes,
                            "faulted fill must not push".into());
                        sh.peer_fault_addrs.borrow_mut().remove(&la);
                        idx += 1;
                        note(&h, true, idx, MEM_TYPE_CACHEABLE, false, "scalar");
                        expect_load(&ctx, &h, idx,
                            (extract(&logical[&la], 0, 4), 0, false, DCACHE_BEAT_ZERO));
                        send(&ctx, h.load_seqr.clone(),
                            load_req(la, 4, idx, MEM_TYPE_CACHEABLE)).await;
                        lr += 1;
                        wait_load_resp(&ctx, &h, lr).await;
                    } else {
                        let addr = 0x8400 + rng.range_u64(0, 63) * 4;
                        sh.peer_fault_addrs.borrow_mut().insert(addr);
                        note(&h, true, idx, MEM_TYPE_NC, false, "scalar");
                        expect_load(&ctx, &h, idx, (0, 1, false, DCACHE_BEAT_ZERO));
                        send(&ctx, h.load_seqr.clone(),
                            load_req(addr, 4, idx, MEM_TYPE_NC)).await;
                        lr += 1;
                        wait_load_resp(&ctx, &h, lr).await;
                        sh.peer_fault_addrs.borrow_mut().remove(&addr);
                    }
                }
                _ => {
                    // Concurrent bursts: NC slots overlap (NUM_NC=2,
                    // third held), or concurrent cacheable loads.
                    if rng.bool_pct(50) {
                        sh.op("concurrent_nc_overlap");
                        for k in 0..3u64 {
                            idx += 1;
                            let addr = 0x8800 + k * 64 + rng.range_u64(0, 15) * 4;
                            let mut exp = 0u64;
                            for i in 0..4u64 {
                                exp |= (sh.mem_byte(addr + i) as u64) << (i * 8);
                            }
                            note(&h, true, idx, MEM_TYPE_NC, false, "scalar");
                            expect_load(&ctx, &h, idx, (exp, 0, false, DCACHE_BEAT_ZERO));
                            send_async(&ctx, h.load_seqr.clone(),
                                load_req(addr, 4, idx, MEM_TYPE_NC));
                            lr += 1;
                        }
                        wait_load_resp(&ctx, &h, lr).await;
                    } else {
                        // Distinct lines: same-line concurrent
                        // want_refill demands merge into one push
                        // (one acquisition), so per-demand push
                        // counting requires distinct lines here.
                        let base = rng.range_u64(0, 23) as usize;
                        for k in 0..3usize {
                            idx += 1;
                            let la2 = pool[(base + k * 7) % pool.len()];
                            let line = logical[&la2];
                            let want_refill = rng.bool_pct(40);
                            let mut r = load_req(la2, 4, idx, MEM_TYPE_CACHEABLE);
                            r.want_refill = want_refill;
                            note(&h, true, idx, MEM_TYPE_CACHEABLE, false, "scalar");
                            expect_load(&ctx, &h, idx,
                                (extract(&line, 0, 4), 0, false, DCACHE_BEAT_ZERO));
                            if want_refill {
                                expect_push(&ctx, &h, la2, line);
                                pushes += 1;
                            }
                            send_async(&ctx, h.load_seqr.clone(), r);
                            lr += 1;
                        }
                        wait_load_resp(&ctx, &h, lr).await;
                        ctx.wait_cycles(10).await;
                        check(&ctx, sh.push.borrow().len() == pushes,
                            format!("concurrent push exactly-once {} vs {pushes}",
                                sh.push.borrow().len()));
                    }
                }
            }
        }

        // Final coherence: flush every pool line, read back from
        // memory over the NC path; logical contents must match.
        for (i, &la) in pool.iter().enumerate() {
            let tag = 0x8000 + i as u16;
            note(&h, false, tag as usize, MEM_TYPE_CACHEABLE, false, "cbo");
            sh.ack_board.borrow_mut().write_expected(&ctx, tag);
            send(&ctx, h.ctrl_seqr.clone(),
                CacheCtrlCmd { space: 0, op: CBO_FLUSH, line_addr: la, tag }).await;
            acks += 1;
            let sh2 = sh.clone();
            wait_until(&ctx, "final flush ack", 600,
                move || sh2.ack.borrow().len() >= acks).await;
        }
        ctx.wait_cycles(8).await;
        for &la in &pool {
            idx += 1;
            note(&h, true, idx, MEM_TYPE_NC, false, "scalar");
            expect_load(&ctx, &h, idx,
                (extract(&logical[&la], 0, 8), 0, false, DCACHE_BEAT_ZERO));
            send(&ctx, h.load_seqr.clone(), load_req(la, 8, idx, MEM_TYPE_NC)).await;
            lr += 1;
            wait_load_resp(&ctx, &h, lr).await;
        }
        ctx.wait_cycles(10).await;

        // Exactly-once counters + overlap/writeback evidence.
        check(&ctx, sh.load_resp.borrow().len() == lr,
            format!("load resp exactly-once {} vs {lr}", sh.load_resp.borrow().len()));
        check(&ctx, sh.store_resp.borrow().len() == sr,
            format!("store resp exactly-once {} vs {sr}", sh.store_resp.borrow().len()));
        check(&ctx, sh.push.borrow().len() == pushes,
            format!("push exactly-once {} vs {pushes}", sh.push.borrow().len()));
        check(&ctx, sh.ack.borrow().len() == acks,
            format!("ack exactly-once {} vs {acks}", sh.ack.borrow().len()));
        check(&ctx, sh.mem_req.borrow().len() == sh.peer_responded.get(),
            "every mem req answered exactly once by peer".into());
        check(&ctx, sh.mem_outstanding.get() == 0, "no mem req outstanding".into());
        check(&ctx, sh.mem_max_outstanding.get() >= 2,
            format!("concurrent overlap observed, max outstanding {}",
                sh.mem_max_outstanding.get()));
        let wbs = sh.mem_req.borrow().iter().filter(|r| r.is_write).count();
        check(&ctx, wbs > 0, "evicting pool must produce writebacks".into());
    })
}

// ---------------------------------------------------------------- tests
#[test]
fn uvm_directed_core() {
    let (result, _s) = run_scenario("pl2_uvm_directed_core", 1, false, directed_core);
    assert!(result.passed, "{}", result.report);
}

#[test]
fn uvm_resource_limits() {
    let (result, _s) = run_scenario("pl2_uvm_resource_limits", 2, false, resource_limits);
    assert!(result.passed, "{}", result.report);
}

#[test]
fn uvm_random_seed_sweep() {
    let regression = run_regression("pl2_uvm_random", &seed_range(1, 8), |seed| {
        run_scenario("pl2_uvm_random", seed, true, random_refmodel).0
    });
    assert!(regression.passed(), "{}", regression.summary());
}

#[test]
fn uvm_coverage_closure() {
    // Merge across every scenario family. Op/NCross/Transitions go
    // through serialized merge (merge_serialized_runs / merge_json)
    // to exercise cross-run coverage merging; the rest merge
    // directly. Closure is over op + access/memclass/excl/form/
    // outcome coverpoints individually, legacy cross, NCross,
    // access x excl, access x form, and monitor transitions.
    let mut merged = Coverage::new();
    let mut op_json: Vec<String> = Vec::new();
    let mut absorb = |merged: &mut Coverage, shared: &Rc<Shared>| {
        let cov = shared.coverage.borrow();
        op_json.push(cov.op.to_json());
        merged.access.merge(&cov.access).expect("access merge");
        merged.class.merge(&cov.class).expect("class merge");
        merged.cross.merge(&cov.cross).expect("cross merge");
        merged.memclass.merge(&cov.memclass).expect("memclass merge");
        merged.excl_axis.merge(&cov.excl_axis).expect("excl merge");
        merged.form.merge(&cov.form).expect("form merge");
        merged.outcome.merge(&cov.outcome).expect("outcome merge");
        merged.ncross.merge_json(&cov.ncross.to_json()).expect("ncross merge_json");
        merged.cross_excl.merge(&cov.cross_excl).expect("cross_excl merge");
        merged.cross_form.merge(&cov.cross_form).expect("cross_form merge");
        merged.trans.merge_json(&cov.trans.to_json()).expect("trans merge_json");
    };
    let (r, s) = run_scenario("pl2_uvm_directed_core", 1, false, directed_core);
    assert!(r.passed, "{}", r.report);
    absorb(&mut merged, &s);
    let (r, s) = run_scenario("pl2_uvm_resource_limits", 2, false, resource_limits);
    assert!(r.passed, "{}", r.report);
    absorb(&mut merged, &s);
    let (r, s) = run_scenario("pl2_uvm_orthogonal", 11, false, orthogonal_crosses);
    assert!(r.passed, "{}", r.report);
    absorb(&mut merged, &s);
    let (r, s) = run_scenario("pl2_uvm_sink_stalls", 12, false, sink_stalls_all_ports);
    assert!(r.passed, "{}", r.report);
    absorb(&mut merged, &s);
    for seed in seed_range(1, 8) {
        let (r, s) = run_scenario("pl2_uvm_random", seed, true, random_refmodel);
        assert!(r.passed, "seed {seed}: {}", r.report);
        absorb(&mut merged, &s);
    }
    for seed in seed_range(1, 4) {
        let (r, s) = run_scenario("pl2_uvm_random_breadth", seed, true, random_breadth);
        assert!(r.passed, "breadth seed {seed}: {}", r.report);
        absorb(&mut merged, &s);
    }
    // Spec-probe scenarios carry their own bins (the F6 excl
    // verdict bin is monitor-sampled in orthogonal; the F6 probe
    // covers the no-grant outcome).
    for (name, seed, scenario) in [
        ("spec_partial_zero", 3u64, spec_partial_zero_span_only as Scenario),
        ("spec_inval_dirty", 4, spec_inval_dirty_must_not_discard),
        ("spec_nc_maint", 6, spec_nc_maintenance_scenario),
        ("spec_victim_invalid", 7, spec_victim_prefers_invalid_way),
        ("spec_excl_verdict", 5, spec_excl_verdict_scenario),
    ] {
        let (r, s) = run_scenario(name, seed, false, scenario);
        assert!(r.passed, "{name}: {}", r.report);
        absorb(&mut merged, &s);
    }
    let op_refs: Vec<&str> = op_json.iter().map(|j| j.as_str()).collect();
    merge_serialized_runs(&mut merged.op, &op_refs).expect("op serialized merge");
    assert!(merged.unhit().is_empty(),
        "coverage not closed: {:?}\n{}", merged.unhit(),
        merged.report_lines().join("\n"));
}

#[test]
fn spec_partial_cbo_zero_must_zero_span_only() {
    let (result, _s) = run_scenario("spec_partial_zero", 3, false, spec_partial_zero_span_only);
    assert!(result.passed, "{}", result.report);
}

#[test]
fn spec_inval_must_not_discard_dirty_bytes() {
    let (result, _s) = run_scenario("spec_inval_dirty", 4, false, spec_inval_dirty_must_not_discard);
    assert!(result.passed, "{}", result.report);
}

#[test]
fn spec_excl_verdict_must_come_from_monitor() {
    let (result, _s) = run_scenario("spec_excl_verdict", 5, false, spec_excl_verdict_scenario);
    assert!(result.passed, "{}", result.report);
}

#[test]
fn spec_nc_maintenance_must_fault() {
    let (result, _s) = run_scenario("spec_nc_maint", 6, false, spec_nc_maintenance_scenario);
    assert!(result.passed, "{}", result.report);
}

#[test]
fn spec_victim_must_prefer_invalid_way() {
    let (result, _s) = run_scenario("spec_victim_invalid", 7, false, spec_victim_prefers_invalid_way);
    assert!(result.passed, "{}", result.report);
}

#[test]
fn uvm_orthogonal_crosses_and_mem_board() {
    let (result, _s) = run_scenario("pl2_uvm_orthogonal", 11, false, orthogonal_crosses);
    assert!(result.passed, "{}", result.report);
}

#[test]
fn uvm_sink_stalls_all_ports() {
    let (result, _s) = run_scenario("pl2_uvm_sink_stalls", 12, false, sink_stalls_all_ports);
    assert!(result.passed, "{}", result.report);
}

#[test]
fn uvm_require_closure_gate_fires() {
    // The gate is actually exercised: an unclosed run with
    // require_closure armed must fail naming the unhit bins.
    let (result, _s) = run_scenario("pl2_uvm_closure_gate", 13, false, closure_gate_probe);
    assert!(!result.passed, "closure gate did not fire:\n{}", result.report);
    assert!(result.report.contains("coverage not closed"),
        "gate failure must name unhit coverage:\n{}", result.report);
}

#[test]
fn uvm_random_breadth_seed_sweep() {
    let regression = run_regression("pl2_uvm_random_breadth", &seed_range(1, 4), |seed| {
        run_scenario("pl2_uvm_random_breadth", seed, true, random_breadth).0
    });
    assert!(regression.passed(), "{}", regression.summary());
}

// ---------------------------------------------------------------- V3 direct harness (reset/geometry)
// Reset and geometry need Sim-level control (tick_reset, alternate
// const generics) that the UVM env does not expose; these use the
// same sinks plus tap receivers for exact payload/count checks.
struct DirectSim {
    sim: Sim,
    load_in: Caller<L1DPL2LoadReq, ()>,
    store_in: Caller<L1DPL2StoreReq, ()>,
    ctrl_in: Caller<CacheCtrlCmd, ()>,
    mem_resp_in: Caller<PL2MemResp, ()>,
    load_resp: TapReceiver<L1DPL2LoadResp, ()>,
    store_resp: TapReceiver<L1DPL2StoreResp, ()>,
    push: TapReceiver<PL2RefillPush, ()>,
    mem_req: TapReceiver<PL2MemReq, ()>,
    ack: TapReceiver<CacheCtrlAck, ()>,
}
macro_rules! direct_sim {
    ($dut:ty) => {{
        let mut sim = Sim::new();
        let dut = sim.add_named("pl2", <$dut>::construct());
        let load_resp_sink = sim.add_named("load_resp_sink", LoadRespSink::construct());
        let store_resp_sink = sim.add_named("store_resp_sink", StoreRespSink::construct());
        let push_sink = sim.add_named("push_sink", PushSink::construct());
        let mem_req_sink = sim.add_named("mem_req_sink", MemReqSink::construct());
        let ack_sink = sim.add_named("ack_sink", AckSink::construct());
        let svc_sink = sim.add_named("svc_sink", PL2ServiceSinkCL::construct());
        bind_pl2_service_sink(&dut, &svc_sink);
        {
            let mut d = dut.borrow_mut();
            bind(&mut d.l1d_pl2_load_resp, &load_resp_sink, LoadRespSink::recv_ref());
            bind(&mut d.l1d_pl2_store_resp, &store_resp_sink, StoreRespSink::recv_ref());
            bind(&mut d.pl2_refill_push, &push_sink, PushSink::recv_ref());
            bind(&mut d.pl2_mem_req, &mem_req_sink, MemReqSink::recv_ref());
            bind(&mut d.cache_ctrl_ack, &ack_sink, AckSink::recv_ref());
        }
        let taps = (
            sim.tap(&dut.borrow().l1d_pl2_load_resp.clone(), "load_resp"),
            sim.tap(&dut.borrow().l1d_pl2_store_resp.clone(), "store_resp"),
            sim.tap(&dut.borrow().pl2_refill_push.clone(), "push"),
            sim.tap(&dut.borrow().pl2_mem_req.clone(), "mem_req"),
            sim.tap(&dut.borrow().cache_ctrl_ack.clone(), "ack"),
        );
        let mut load_in = Caller::<L1DPL2LoadReq, ()>::unbound();
        bind(&mut load_in, &dut, <$dut>::l1d_pl2_load_req_ref());
        let mut store_in = Caller::<L1DPL2StoreReq, ()>::unbound();
        bind(&mut store_in, &dut, <$dut>::l1d_pl2_store_req_ref());
        let mut ctrl_in = Caller::<CacheCtrlCmd, ()>::unbound();
        bind(&mut ctrl_in, &dut, <$dut>::cache_ctrl_cmd_ref());
        let mut mem_resp_in = Caller::<PL2MemResp, ()>::unbound();
        bind(&mut mem_resp_in, &dut, <$dut>::pl2_mem_resp_ref());
        sim.declare_external(&load_in);
        sim.declare_external(&store_in);
        sim.declare_external(&ctrl_in);
        sim.declare_external(&mem_resp_in);
        sim.elaborate().expect("elaborate direct PL2 sim");
        DirectSim {
            sim, load_in, store_in, ctrl_in, mem_resp_in,
            load_resp: taps.0, store_resp: taps.1, push: taps.2,
            mem_req: taps.3, ack: taps.4,
        }
    }};
}
impl DirectSim {
    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.sim.tick();
        }
    }
    fn load(&mut self, req: L1DPL2LoadReq) {
        let c = self.load_in.clone();
        self.sim.tick_with(|| c.call(req));
    }
    fn store(&mut self, req: L1DPL2StoreReq) {
        let c = self.store_in.clone();
        self.sim.tick_with(|| c.call(req));
    }
    fn ctrl(&mut self, cmd: CacheCtrlCmd) {
        let c = self.ctrl_in.clone();
        self.sim.tick_with(|| c.call(cmd));
    }
    fn mem_respond(&mut self, req: PL2MemReq, data: CacheLineBytes, error: bool) {
        let c = self.mem_resp_in.clone();
        self.sim.tick_with(|| c.call(PL2MemResp { id: req.id, data, error, exok: false }));
    }
    /// Tick until a memory request is observed; return it.
    fn wait_mem_req(&mut self) -> PL2MemReq {
        for _ in 0..200 {
            if let Some(ev) = self.mem_req.try_recv() {
                return ev.args;
            }
            self.sim.tick();
        }
        panic!("timeout waiting for mem req");
    }
    fn drain_load_resp(&mut self) -> Vec<L1DPL2LoadResp> {
        self.load_resp.drain().into_iter().map(|ev| ev.args).collect()
    }
}

/// Spec 6.4: cold reset clears validity and outstanding identities.
/// A dirty resident line must not survive reset, an outstanding
/// fill's stale response must not install or respond after reset,
/// and the cache must work normally afterwards, exactly once.
#[test]
fn reset_clears_state_and_stale_response() {
    let mut d = direct_sim!(Dut);
    d.ticks(2);
    // Fill 0x2000, make it dirty, verify hit sees dirty byte.
    d.load(load_req(0x2000, 4, 1, MEM_TYPE_CACHEABLE));
    let req = d.wait_mem_req();
    assert_eq!(req.paddr, 0x2000);
    d.mem_respond(req, line_seed(0x2000), false);
    d.ticks(10);
    assert_eq!(d.drain_load_resp().len(), 1);
    let mut dirty = line_seed(0x2000);
    dirty[0] = 0x5A;
    d.store(store_req(0x2000, 64, 0, CBO_NONE, 0, MEM_TYPE_CACHEABLE, u64::MAX, dirty));
    d.ticks(8);
    d.load(load_req(0x2000, 4, 2, MEM_TYPE_CACHEABLE));
    d.ticks(10);
    let resp = d.drain_load_resp();
    assert_eq!(resp.len(), 1);
    assert_eq!(resp[0].data, extract(&dirty, 0, 4), "dirty hit before reset");
    assert!(d.mem_req.is_empty(), "hit must not fetch");

    // Cold reset: line gone, next load misses and returns the
    // memory version, not the pre-reset dirty bytes.
    d.sim.tick_reset();
    d.ticks(4);
    assert!(d.load_resp.is_empty() && d.push.is_empty() && d.ack.is_empty()
            && d.store_resp.is_empty(),
        "reset must not emit responses/pushes/acks");
    d.load(load_req(0x2000, 4, 3, MEM_TYPE_CACHEABLE));
    let req = d.wait_mem_req();
    assert_eq!(req.paddr, 0x2000, "post-reset load must miss");
    d.mem_respond(req, line_seed(0x2000), false);
    d.ticks(10);
    let resp = d.drain_load_resp();
    assert_eq!(resp.len(), 1, "exactly one post-reset response");
    assert_eq!(resp[0].idx, 3);
    assert_eq!(resp[0].data, extract(&line_seed(0x2000), 0, 4),
        "pre-reset dirty bytes must not survive cold reset");

    // Outstanding fill across reset: stale response is inert.
    d.load(load_req(0x2100, 4, 4, MEM_TYPE_CACHEABLE));
    let stale = d.wait_mem_req();
    assert_eq!(stale.paddr, 0x2100);
    d.sim.tick_reset();
    d.ticks(2);
    d.mem_respond(stale, line_seed(0x2100), false);
    d.ticks(14);
    assert!(d.load_resp.is_empty(),
        "stale fill response after reset must not respond");
    assert!(d.push.is_empty(), "stale fill must not push");
    // Fresh load of the same line misses again and completes once.
    d.load(load_req(0x2100, 4, 5, MEM_TYPE_CACHEABLE));
    let req = d.wait_mem_req();
    assert_eq!(req.paddr, 0x2100, "stale fill must not install");
    d.mem_respond(req, line_seed(0x2100), false);
    d.ticks(10);
    let resp = d.drain_load_resp();
    assert_eq!(resp.len(), 1);
    assert_eq!(resp[0].idx, 5);
    assert_eq!(resp[0].data, extract(&line_seed(0x2100), 0, 4));
    assert!(d.mem_req.is_empty() && d.ack.is_empty() && d.store_resp.is_empty(),
        "exactly-once: no trailing traffic after reset sequence");
}

/// Geometry smoke body shared by spec and legacy-default shapes:
/// miss fill, hit, dirty store, flush writeback payload, one ack.
fn geometry_smoke(d: &mut DirectSim, lat_ticks: usize) {
    d.ticks(2);
    let mut l = load_req(0x40_0000, 4, 1, MEM_TYPE_CACHEABLE);
    l.want_refill = true;
    d.load(l);
    let req = d.wait_mem_req();
    assert_eq!((req.paddr, req.size, req.is_write), (0x40_0000, 64, false));
    d.mem_respond(req, line_seed(0x40_0000), false);
    d.ticks(lat_ticks + 10);
    let resp = d.drain_load_resp();
    assert_eq!(resp.len(), 1);
    assert_eq!(resp[0].data, extract(&line_seed(0x40_0000), 0, 4));
    let pushes: Vec<_> = d.push.drain().into_iter().map(|ev| ev.args).collect();
    assert_eq!(pushes.len(), 1, "exactly one refill push");
    assert_eq!(pushes[0].line_data, line_seed(0x40_0000));
    // Hit, no memory traffic.
    d.load(load_req(0x40_0004, 4, 2, MEM_TYPE_CACHEABLE));
    d.ticks(lat_ticks + 10);
    assert_eq!(d.drain_load_resp().len(), 1);
    assert!(d.mem_req.is_empty(), "hit must not fetch");
    // Dirty full-line store, flush: WB payload exact, ack once.
    let dirty = line_seed(0x40_1000);
    d.store(store_req(0x40_1000, 64, 0, CBO_NONE, 0, MEM_TYPE_CACHEABLE, u64::MAX, dirty));
    d.ticks(lat_ticks + 10);
    assert!(d.mem_req.is_empty(), "full overwrite must not fetch");
    d.ctrl(CacheCtrlCmd { space: 0, op: CBO_FLUSH, line_addr: 0x40_1000, tag: 9 });
    let wb = d.wait_mem_req();
    assert!(wb.is_write && wb.paddr == 0x40_1000 && wb.size == 64);
    assert_eq!(wb.data, dirty, "flush WB payload must be the dirty line");
    assert!(d.ack.is_empty(), "ack must wait for WB completion");
    d.mem_respond(wb, CACHE_LINE_ZERO, false);
    d.ticks(lat_ticks + 10);
    let acks: Vec<_> = d.ack.drain().into_iter().map(|ev| ev.args).collect();
    assert_eq!(acks.len(), 1, "exactly one ack");
    assert_eq!(acks[0].tag, 9);
    assert!(d.mem_req.is_empty() && d.load_resp.is_empty()
            && d.store_resp.is_empty() && d.push.is_empty(),
        "exactly-once: no trailing traffic");
}

/// Spec 7.1 default geometry is 1 MiB: 2048 sets x 8 ways x 64 B.
/// The type defaults carry that capacity; an explicit spec shape
/// (resources approximated: 128 entries, 16 NC slots, L2_LAT=10)
/// also smokes. Construction needs a large stack (1 MiB data
/// array by value), so the smoke runs on a big-stack thread.
#[test]
fn default_geometry_smoke() {
    std::thread::Builder::new()
        .stack_size(512 << 20)
        .spawn(|| {
            // Spec geometry: 2048 x 8 x 64 = 1 MiB.
            assert_eq!(2048 * 8 * 64, 1 << 20);
            let mut d = direct_sim!(PL2CacheCL<2048, 8, 128, 32, 8, 16, 8, 3, 10, 64>);
            geometry_smoke(&mut d, 10);
            // Type defaults: 2048 x 8 x 64 = 1 MiB (spec 7.1).
            // Pin the default set/way counts, not just smoke it.
            let dut: PL2CacheCL = PL2CacheCL::construct();
            // Spec 2.1/7.1 organization: C=2, K=4, U=2,
            // D/U=128 tag rows, W=8; C*K*D = 2048 sets.
            assert_eq!(dut.state_valid.len(), 2, "default clusters C");
            assert_eq!(dut.state_valid[0].len(), 4, "default banks K");
            assert_eq!(dut.state_valid[0][0].len(), 2, "default subbanks U");
            assert_eq!(dut.state_valid[0][0][0].len(), 128, "default tag rows D/U");
            assert_eq!(dut.state_valid[0][0][0][0].len(), 8, "default ASSOC");
            assert_eq!(dut.state_data[0][0].len(), 256, "default sets per bank D");
            assert_eq!(dut.state_data[0][0][0][0].len(), 4, "default sectors");
            assert_eq!(dut.index_bits, 11, "default index bits");
            drop(dut);
            let mut d = direct_sim!(PL2CacheCL);
            geometry_smoke(&mut d, 10);
        })
        .unwrap()
        .join()
        .unwrap();
}

// Config rejection: construct-time asserts that exist today.
#[test]
#[should_panic(expected = "NUM_SETS must be pow2")]
fn config_rejects_non_pow2_sets() {
    let _ = PL2CacheCL::<3, 2, 4, 4, 4, 2, 4, 2, 4, 16>::construct();
}
#[test]
#[should_panic(expected = "ASSOC must be pow2")]
fn config_rejects_non_pow2_assoc() {
    let _ = PL2CacheCL::<4, 3, 4, 4, 4, 2, 4, 2, 4, 16, 2, 2, 1, 1, 1>::construct();
}
#[test]
#[should_panic]
fn config_rejects_single_mshr() {
    let _ = PL2CacheCL::<4, 2, 1, 4, 4, 2, 4, 2, 4, 16, 2, 2, 1, 1, 1>::construct();
}
#[test]
#[should_panic(expected = "L2_LAT")]
fn config_rejects_latency_below_l1() {
    // L1_HIT_LAT=3; L2_LAT=2 violates the latency floor.
    let _ = PL2CacheCL::<4, 2, 4, 4, 4, 2, 4, 2, 2, 16, 2, 2, 1, 1, 1>::construct();
}

/// Spec 7.2: a configuration requires nonzero shared and protected
/// capacities. Zero waiter/response/read-port capacities are
/// accepted by construct today -- red probe, do not fix DUT here.
#[test]
fn spec_zero_capacity_config_must_be_rejected() {
    let mut accepted = Vec::new();
    if std::panic::catch_unwind(|| {
        let _ = PL2CacheCL::<4, 2, 4, 0, 4, 2, 4, 2, 4, 16, 2, 2, 1, 1, 1>::construct();
    }).is_ok() {
        accepted.push("MAX_W=0");
    }
    if std::panic::catch_unwind(|| {
        let _ = PL2CacheCL::<4, 2, 4, 4, 4, 2, 4, 2, 4, 0, 2, 2, 1, 1, 1>::construct();
    }).is_ok() {
        accepted.push("RESP_SLOTS=0");
    }
    if std::panic::catch_unwind(|| {
        let _ = PL2CacheCL::<4, 2, 4, 4, 4, 2, 4, 0, 4, 16, 2, 2, 1, 1, 1>::construct();
    }).is_ok() {
        accepted.push("N_RD=0");
    }
    assert!(accepted.is_empty(),
        "zero-capacity configurations accepted (spec 7.2): {}", accepted.join(", "));
}
