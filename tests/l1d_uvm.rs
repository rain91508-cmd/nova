//! UVM-style verification environment for `L1DCacheCL` (ratchet-verify).
//!
//! Methodology: hw-dev `impl-verify` (spec is behavior truth; expected
//! values derive from `docs/spec/block/L1DCache_Block_Spec.md`, never
//! from the DUT) + Ratchet `ratchet-uvm-verify` skill (agents with
//! sequencer/driver, tap monitors -> analysis ports, tagged
//! scoreboards, reference model, functional coverage, constrained-
//! random sequences, seed regression with coverage merge).
//!
//! Scope is the legacy interface actually present in the DUT
//! (independent PA load/store, VA-probe trio, PL2 load/store, refill
//! push, CacheCtrl, evict notify). The paired VA/PA load path and the
//! PL2 snoop port of the target spec are not in this DUT; the test
//! plan record maps those clauses as unmatched (queue L1D-1/L1D-2).
//! Tests named `spec_*` assert the spec text where the legacy DUT is
//! expected to diverge; they are kept red as defect evidence and are
//! reconciled in `docs/records/verification_2026-12-29-l1d-pl2-uvm.md`.
//!
//! V1/V2/V3 gap closure (plan 2026-12-29): coverage is monitor-observed
//! where the legacy ports allow it -- demand class axes are classified
//! by input taps at acceptance, outcome (local / PL2 / fault) by the
//! response monitor correlated on (access, idx, is_frag1), and outcome
//! transition bins sample the observed response stream. The `op`
//! coverpoint remains stimulus-labeled for mechanisms with no output
//! signature (e.g. held alloc); spec-probe bins sample only after the
//! observed response has been checked against the spec text. Class
//! axes are orthogonal (memclass x excl x bankmap). The ordered
//! store beat carries beat_data/bank_map/use_bank_map/excl and the
//! PL2 store response exok relays (spec 1.10/1.11, F4 closed in the
//! legacy structure); `spec_ordered_store_*` probes assert both.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use nova::cl::l1dcache::{bind_l1d_snoop_ack_sink, L1DCacheCL, SnoopAckSinkCL, SpecLookupSinkCL};
use nova::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, DcacheBankByte, EvictNotify, L1DPL2LoadReq,
    L1DPL2LoadResp, L1DPL2StoreReq, L1DPL2StoreResp, LoadDCacheResp, LoadToDCacheReq,
    PL2RefillPush, PairedLoadResp, PairedLoadStatus, StoreDCacheResp, StoreToDCacheReq,
    VAProbeCancel, VAProbePA, VAProbeReq,
    VAProbeResp, CACHE_LINE_ZERO, CBO_CLEAN, CBO_FLUSH, CBO_INVAL, CBO_NONE, CBO_ZERO,
    DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO, MEM_TYPE_CACHEABLE,
    MEM_TYPE_IO, MEM_TYPE_NC,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, ExternalId, PendingBatch, Sim, TapReceiver};
use ratchet_verify::prelude::*;

// 4 sets x 2 ways, 2 read ports, 4-deep response FIFO, 4-entry Sbuffer:
// small geometry so full/held/evict corners are reachable in directed
// stimulus (same geometry as tests/l1dcache.rs).
type Dut = L1DCacheCL<4, 2, 2, 8, 4>;

// ---------------------------------------------------------------- sinks
macro_rules! sink {
    ($name:ident, $msg:ty, $default:expr) => {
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
sink!(LoadRespSink, LoadDCacheResp, LoadDCacheResp::default());
sink!(StoreRespSink, StoreDCacheResp, StoreDCacheResp::default());
sink!(ProbeRespSink, VAProbeResp, VAProbeResp::default());
sink!(Pl2LoadSink, L1DPL2LoadReq, L1DPL2LoadReq::default());
sink!(Pl2StoreSink, L1DPL2StoreReq, L1DPL2StoreReq::default());
sink!(AckSink, CacheCtrlAck, CacheCtrlAck::default());
sink!(EvictSink, EvictNotify, EvictNotify::default());
sink!(PairedStatusSink, PairedLoadStatus, PairedLoadStatus::default());
sink!(PairedRespSink, PairedLoadResp, PairedLoadResp::default());

// ---------------------------------------------------------------- coverage
const OP_BINS: &[&str] = &[
    "load_hit", "load_miss", "load_sbuf_full", "load_sbuf_partial", "load_nc", "load_io",
    "load_excl", "load_bankmap", "store_absorb", "store_merge", "store_barrier",
    "store_bankmap", "store_nc", "store_excl", "store_zero", "refill", "refill_evict",
    "refill_suppressed", "cbo_inval", "cbo_clean", "cbo_flush", "ctrl_ack", "dual_inval",
    "probe_hit", "probe_miss", "probe_cancel", "fault_relay", "drain", "drain_maint_prio",
    "full_sbuf_merge", "held_alloc", "ordered_reject_merge", "peek_line",
    // Spec-probe behaviors (V1): sampled after the observed response is
    // checked, in the spec_* / barrier scenarios below.
    "spec_nc_relay_no_overlay", "spec_partial_zero", "spec_probe_excl_sbuf",
    "spec_barrier_order", "spec_ordered_store_fields",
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
    memclass: Coverpoint<String>,
    excl: Coverpoint<String>,
    bankmap: Coverpoint<String>,
    outcome: Coverpoint<String>,
    /// access x memclass x outcome (V1 orthogonal cross).
    cross: NCross,
    /// access x excl x bankmap: excl and bank-map are independent
    /// axes, not memclasses (the pre-V1 single `class` coverpoint
    /// conflated cacheable/nc/excl/bankmap into one axis).
    cross_axes: NCross,
    load_trans: Transitions,
    store_trans: Transitions,
}
fn outcome_transitions(name: &str) -> Transitions {
    let mut t = Transitions::new(name, &["local", "pl2", "fault"]);
    for from in ["local", "pl2", "fault"] {
        for to in ["local", "pl2", "fault"] {
            t = t.transition(from, to);
        }
    }
    t
}
impl Coverage {
    fn new() -> Self {
        let op = cov("l1d_op", OP_BINS)
            .illegal("fault_data_nonzero", |v: &String| v == "fault_data_nonzero");
        let access = cov("l1d_access", &["load", "store"]);
        let memclass = cov("l1d_memclass", &["cacheable", "nc", "io"]);
        let excl = cov("l1d_excl", &["plain", "excl"]);
        let bankmap = cov("l1d_bankmap", &["scalar", "mapped"]);
        let outcome = cov("l1d_outcome", &["local", "pl2", "fault"]);
        // NC/IO demands bypass the arrays and Sbuffer (spec 3.1/3.2):
        // a local NC/IO outcome is structurally impossible, not a
        // stimulus gap, so those four combinations are ignored.
        let cross = NCross::new("l1d_access_x_memclass_x_outcome")
            .axis("access", &["load", "store"])
            .axis("memclass", &["cacheable", "nc", "io"])
            .axis("outcome", &["local", "pl2", "fault"])
            .ignore(&["load", "nc", "local"])
            .ignore(&["load", "io", "local"])
            .ignore(&["store", "nc", "local"])
            .ignore(&["store", "io", "local"]);
        let cross_axes = NCross::new("l1d_access_x_excl_x_bankmap")
            .axis("access", &["load", "store"])
            .axis("excl", &["plain", "excl"])
            .axis("bankmap", &["scalar", "mapped"]);
        Coverage {
            op, access, memclass, excl, bankmap, outcome, cross, cross_axes,
            load_trans: outcome_transitions("l1d_load_outcome_transitions"),
            store_trans: outcome_transitions("l1d_store_outcome_transitions"),
        }
    }
    fn sample_op(&mut self, label: &str) -> Result<(), String> {
        self.op.sample(&label.to_string()).map(|_| ())
    }
    /// Monitor-observed demand completion: axes classified at input
    /// acceptance, outcome at the response (fault > forwarded-to-PL2
    /// > local). Samples every axis coverpoint individually so each
    /// is closure-reported on its own, both crosses, and the
    /// per-access outcome transition stream.
    fn sample_demand(&mut self, d: &DemandInfo, outcome: &str) {
        let excl = if d.excl { "excl" } else { "plain" };
        let bankmap = if d.mapped { "mapped" } else { "scalar" };
        let _ = self.access.sample(&d.access.to_string());
        let _ = self.memclass.sample(&d.memclass.to_string());
        let _ = self.excl.sample(&excl.to_string());
        let _ = self.bankmap.sample(&bankmap.to_string());
        let _ = self.outcome.sample(&outcome.to_string());
        let _ = self.cross.sample_labels(&[d.access, d.memclass, outcome]);
        let _ = self.cross_axes.sample_labels(&[d.access, excl, bankmap]);
        if d.access == "load" {
            let _ = self.load_trans.sample_label(outcome);
        } else {
            let _ = self.store_trans.sample_label(outcome);
        }
    }
    fn unhit(&self) -> Vec<String> {
        let mut u = self.op.unhit_labels();
        for (name, cp) in [
            ("access", &self.access), ("memclass", &self.memclass),
            ("excl", &self.excl), ("bankmap", &self.bankmap),
            ("outcome", &self.outcome),
        ] {
            for l in cp.unhit_labels() {
                u.push(format!("{name}:{l}"));
            }
        }
        if self.cross.percent() < 100.0 {
            u.push(format!("cross {:.1}% unhit {:?}", self.cross.percent(), self.cross.unhit_labels()));
        }
        if self.cross_axes.percent() < 100.0 {
            u.push(format!("cross_axes {:.1}% unhit {:?}", self.cross_axes.percent(), self.cross_axes.unhit_labels()));
        }
        for l in self.load_trans.unhit_labels() {
            u.push(format!("load_trans:{l}"));
        }
        for l in self.store_trans.unhit_labels() {
            u.push(format!("store_trans:{l}"));
        }
        u
    }
    fn report_lines(&self) -> Vec<String> {
        vec![
            self.op.report_line(),
            self.access.report_line(),
            self.memclass.report_line(),
            self.excl.report_line(),
            self.bankmap.report_line(),
            self.outcome.report_line(),
            self.cross.report_line(),
            self.cross_axes.report_line(),
            self.load_trans.report_line(),
            self.store_trans.report_line(),
        ]
    }
    fn merge(&mut self, other: &Coverage) {
        self.op.merge(&other.op).expect("op merge");
        self.access.merge(&other.access).expect("access merge");
        self.memclass.merge(&other.memclass).expect("memclass merge");
        self.excl.merge(&other.excl).expect("excl merge");
        self.bankmap.merge(&other.bankmap).expect("bankmap merge");
        self.outcome.merge(&other.outcome).expect("outcome merge");
        self.cross.merge(&other.cross).expect("cross merge");
        self.cross_axes.merge(&other.cross_axes).expect("cross_axes merge");
        self.load_trans.merge(&other.load_trans).expect("load_trans merge");
        self.store_trans.merge(&other.store_trans).expect("store_trans merge");
    }
}

/// One accepted demand as classified by the input tap monitor.
#[derive(Clone, Copy)]
struct DemandInfo {
    access: &'static str,
    memclass: &'static str,
    excl: bool,
    mapped: bool,
    /// A PL2 load request / ordered store beat for this key was
    /// observed before the response.
    forwarded: bool,
}
fn memclass_of(memory_type: u8) -> &'static str {
    match memory_type {
        MEM_TYPE_NC => "nc",
        MEM_TYPE_IO => "io",
        _ => "cacheable",
    }
}

// ---------------------------------------------------------------- shared / ref-model state
type LoadKey = (usize, bool);
type LoadVal = (u64, u16, bool, [u8; 16]); // data, fault, exok, beat
type StoreVal = (u16, bool); // fault, exok

struct Shared {
    load_board: RefCell<TaggedScoreboard<LoadKey, LoadVal>>,
    store_board: RefCell<TaggedScoreboard<LoadKey, StoreVal>>,
    probe_board: RefCell<TaggedScoreboard<usize, (bool, u64)>>,
    coverage: RefCell<Coverage>,
    load_resp: RefCell<Vec<LoadDCacheResp>>,
    store_resp: RefCell<Vec<StoreDCacheResp>>,
    probe_resp: RefCell<Vec<VAProbeResp>>,
    pl2_load_req: RefCell<Vec<L1DPL2LoadReq>>,
    pl2_store_req: RefCell<Vec<L1DPL2StoreReq>>,
    ack: RefCell<Vec<CacheCtrlAck>>,
    evict: RefCell<Vec<EvictNotify>>,
    require_closure: Cell<bool>,
    /// Accepted demands by (is_store, idx, is_frag1), from input taps.
    demands: RefCell<HashMap<(bool, usize, bool), DemandInfo>>,
    /// Exactly-once counters (V3): responses per demand key and acks
    /// per command tag; a second arrival is an error in the monitor.
    resp_seen: RefCell<HashMap<(bool, usize, bool), usize>>,
    ack_seen: RefCell<HashMap<u16, usize>>,
}
impl Shared {
    fn new() -> Rc<Self> {
        Rc::new(Shared {
            load_board: RefCell::new(TaggedScoreboard::new("l1d_load_resp")),
            store_board: RefCell::new(TaggedScoreboard::new("l1d_store_resp")),
            probe_board: RefCell::new(TaggedScoreboard::new("l1d_probe_resp")),
            coverage: RefCell::new(Coverage::new()),
            load_resp: RefCell::new(Vec::new()),
            store_resp: RefCell::new(Vec::new()),
            probe_resp: RefCell::new(Vec::new()),
            pl2_load_req: RefCell::new(Vec::new()),
            pl2_store_req: RefCell::new(Vec::new()),
            ack: RefCell::new(Vec::new()),
            evict: RefCell::new(Vec::new()),
            require_closure: Cell::new(false),
            demands: RefCell::new(HashMap::new()),
            resp_seen: RefCell::new(HashMap::new()),
            ack_seen: RefCell::new(HashMap::new()),
        })
    }
    fn op(&self, label: &str) {
        let _ = self.coverage.borrow_mut().sample_op(label);
    }
    fn note_demand(&self, is_store: bool, idx: usize, frag: bool, info: DemandInfo) {
        self.demands.borrow_mut().insert((is_store, idx, frag), info);
    }
    fn note_forwarded(&self, is_store: bool, idx: usize, frag: bool) {
        if let Some(d) = self.demands.borrow_mut().get_mut(&(is_store, idx, frag)) {
            d.forwarded = true;
        }
    }
    /// Response-monitor completion: exactly-once check plus
    /// monitor-observed coverage sampling for this demand.
    fn note_response(&self, ctx: &Ctx, is_store: bool, idx: usize, frag: bool, fault: u16) {
        let key = (is_store, idx, frag);
        let n = {
            let mut seen = self.resp_seen.borrow_mut();
            let e = seen.entry(key).or_insert(0);
            *e += 1;
            *e
        };
        if n > 1 {
            ctx.error(format!(
                "exactly-once violated: {} resp idx {idx} frag {frag} arrived {n} times (spec 1.6/1.7)",
                if is_store { "store" } else { "load" }
            ));
        }
        if let Some(d) = self.demands.borrow_mut().remove(&key) {
            let outcome = if fault != 0 {
                "fault"
            } else if d.forwarded {
                "pl2"
            } else {
                "local"
            };
            self.coverage.borrow_mut().sample_demand(&d, outcome);
        }
    }
}

#[derive(Clone)]
#[allow(dead_code)] // sink handles retained for stall control
struct Handles {
    shared: Rc<Shared>,
    load_seqr: Sequencer<LoadToDCacheReq, ()>,
    store_seqr: Sequencer<StoreToDCacheReq, ()>,
    probe_req_seqr: Sequencer<VAProbeReq, ()>,
    probe_pa_seqr: Sequencer<VAProbePA, ()>,
    probe_cancel_seqr: Sequencer<VAProbeCancel, ()>,
    pl2_load_resp_seqr: Sequencer<L1DPL2LoadResp, ()>,
    pl2_store_resp_seqr: Sequencer<L1DPL2StoreResp, ()>,
    refill_seqr: Sequencer<PL2RefillPush, ()>,
    ctrl_seqr: Sequencer<CacheCtrlCmd, ()>,
    pl2_store_sink: CompHandle<Pl2StoreSink>,
    load_resp_sink: CompHandle<LoadRespSink>,
    store_resp_sink: CompHandle<StoreRespSink>,
    probe_resp_sink: CompHandle<ProbeRespSink>,
    pl2_load_sink: CompHandle<Pl2LoadSink>,
    ack_sink: CompHandle<AckSink>,
    evict_sink: CompHandle<EvictSink>,
    dut: CompHandle<Dut>,
    sbuf_empty: Caller<(), bool>,
}

type Scenario = fn(Ctx, Handles) -> Pin<Box<dyn Future<Output = ()>>>;

// ---------------------------------------------------------------- agents / env
struct Agent<Req: Clone + 'static> {
    name: &'static str,
    ext: ExternalId,
    caller: Caller<Req, ()>,
    seqr: Sequencer<Req, ()>,
}
impl<Req: Clone + 'static> Component for Agent<Req> {
    fn run(&mut self, ctx: &Ctx) {
        let _mode = AgentMode::from_knob(ctx, "agent_mode");
        spawn_ready_valid_driver(
            ctx,
            self.name,
            self.ext,
            self.caller.clone(),
            self.seqr.port(),
            |_, _| (),
        );
    }
}

struct Taps {
    load_req: Option<TapReceiver<LoadToDCacheReq, ()>>,
    store_req: Option<TapReceiver<StoreToDCacheReq, ()>>,
    load_resp: Option<TapReceiver<LoadDCacheResp, ()>>,
    store_resp: Option<TapReceiver<StoreDCacheResp, ()>>,
    probe_resp: Option<TapReceiver<VAProbeResp, ()>>,
    pl2_load_req: Option<TapReceiver<L1DPL2LoadReq, ()>>,
    pl2_store_req: Option<TapReceiver<L1DPL2StoreReq, ()>>,
    ack: Option<TapReceiver<CacheCtrlAck, ()>>,
    evict: Option<TapReceiver<EvictNotify, ()>>,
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
        // Monitors: tap -> analysis port -> scoreboard actual + log.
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
                    Some(ev.args)
                });
            }};
        }
        // Input taps classify accepted demands (monitor-observed
        // class axes); spawned first so registration precedes any
        // response for the same key.
        monitor!(self.taps.load_req, "mon_load_req", LoadToDCacheReq, |sh: &Rc<Shared>, _c: &Ctx, m: &LoadToDCacheReq| {
            sh.note_demand(false, m.idx, m.is_frag1, DemandInfo {
                access: "load", memclass: memclass_of(m.memory_type),
                excl: m.excl, mapped: m.use_bank_map, forwarded: false,
            });
        });
        monitor!(self.taps.store_req, "mon_store_req", StoreToDCacheReq, |sh: &Rc<Shared>, _c: &Ctx, m: &StoreToDCacheReq| {
            sh.note_demand(true, m.idx, m.is_frag1, DemandInfo {
                access: "store", memclass: memclass_of(m.memory_type),
                excl: m.excl, mapped: m.use_bank_map, forwarded: false,
            });
        });
        monitor!(self.taps.load_resp, "mon_load_resp", LoadDCacheResp, |sh: &Rc<Shared>, c: &Ctx, m: &LoadDCacheResp| {
            if m.fault != 0 && (m.data != 0 || m.beat_data != DCACHE_BEAT_ZERO) {
                // Illegal bin: spec 1.6, a fault supplies no usable data.
                if let Err(label) = sh.coverage.borrow_mut().sample_op("fault_data_nonzero") {
                    c.error(format!("illegal coverage bin {label}: fault resp idx {} data {:#x}", m.idx, m.data));
                }
            }
            sh.note_response(c, false, m.idx, m.is_frag1, m.fault);
            sh.load_board.borrow_mut().write_actual(c, (m.idx, m.is_frag1), (m.data, m.fault, m.exok, m.beat_data));
            sh.load_resp.borrow_mut().push(*m);
        });
        monitor!(self.taps.store_resp, "mon_store_resp", StoreDCacheResp, |sh: &Rc<Shared>, c: &Ctx, m: &StoreDCacheResp| {
            sh.note_response(c, true, m.idx, m.is_frag1, m.fault);
            sh.store_board.borrow_mut().write_actual(c, (m.idx, m.is_frag1), (m.fault, m.exok));
            sh.store_resp.borrow_mut().push(*m);
        });
        monitor!(self.taps.probe_resp, "mon_probe_resp", VAProbeResp, |sh: &Rc<Shared>, c: &Ctx, m: &VAProbeResp| {
            sh.probe_board.borrow_mut().write_actual(c, m.tag, (m.hit, m.data));
            sh.probe_resp.borrow_mut().push(*m);
        });
        monitor!(self.taps.pl2_load_req, "mon_pl2_load_req", L1DPL2LoadReq, |sh: &Rc<Shared>, _c: &Ctx, m: &L1DPL2LoadReq| {
            sh.note_forwarded(false, m.idx, m.is_frag1);
            sh.pl2_load_req.borrow_mut().push(*m);
        });
        monitor!(self.taps.pl2_store_req, "mon_pl2_store_req", L1DPL2StoreReq, |sh: &Rc<Shared>, _c: &Ctx, m: &L1DPL2StoreReq| {
            if m.line_mask != 0 {
                sh.op("drain");
            } else {
                // Ordered store / maintenance beat (spec 1.10).
                sh.note_forwarded(true, m.idx, m.is_frag1);
            }
            sh.pl2_store_req.borrow_mut().push(*m);
        });
        monitor!(self.taps.ack, "mon_ack", CacheCtrlAck, |sh: &Rc<Shared>, c: &Ctx, m: &CacheCtrlAck| {
            sh.op("ctrl_ack");
            let n = {
                let mut seen = sh.ack_seen.borrow_mut();
                let e = seen.entry(m.tag).or_insert(0);
                *e += 1;
                *e
            };
            if n > 1 {
                c.error(format!("exactly-once violated: ack tag {} arrived {n} times (spec 1.14)", m.tag));
            }
            sh.ack.borrow_mut().push(*m);
        });
        monitor!(self.taps.evict, "mon_evict", EvictNotify, |sh: &Rc<Shared>, _c: &Ctx, m: &EvictNotify| {
            sh.evict.borrow_mut().push(*m);
        });

        let _ops = ctx.knob_u64("ops", 120);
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
        sh.load_board.borrow().check(ctx);
        sh.store_board.borrow().check(ctx);
        sh.probe_board.borrow().check(ctx);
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

// ---------------------------------------------------------------- sim construction
fn run_scenario(name: &str, seed: u64, scenario: Scenario) -> (TestResult, Rc<Shared>) {
    let mut sim = Sim::new();
    let dut = sim.add_named("l1d", Dut::construct());
    let snoop_ack_sink = sim.add_named("snoop_ack_sink", SnoopAckSinkCL::construct());
    bind_l1d_snoop_ack_sink(&dut, &snoop_ack_sink);
    let load_resp_sink = sim.add_named("load_resp_sink", LoadRespSink::construct());
    let store_resp_sink = sim.add_named("store_resp_sink", StoreRespSink::construct());
    let probe_resp_sink = sim.add_named("probe_resp_sink", ProbeRespSink::construct());
    let pl2_load_sink = sim.add_named("pl2_load_sink", Pl2LoadSink::construct());
    let pl2_store_sink = sim.add_named("pl2_store_sink", Pl2StoreSink::construct());
    let ack_sink = sim.add_named("ack_sink", AckSink::construct());
    let evict_sink = sim.add_named("evict_sink", EvictSink::construct());
    let paired_status_sink = sim.add_named("paired_status_sink", PairedStatusSink::construct());
    let paired_resp_sink = sim.add_named("paired_resp_sink", PairedRespSink::construct());
    let spec_sink = sim.add_named("spec_sink", SpecLookupSinkCL::construct());
    {
        let mut d = dut.borrow_mut();
        bind(&mut d.lsq_dcache_paired_status, &paired_status_sink, PairedStatusSink::recv_ref());
        bind(&mut d.lsq_dcache_paired_load_resp, &paired_resp_sink, PairedRespSink::recv_ref());
        bind(&mut d.pl2_lookup, &spec_sink, SpecLookupSinkCL::pl2_lookup_in_ref());
        bind(&mut d.pl2_resolve, &spec_sink, SpecLookupSinkCL::pl2_resolve_in_ref());
        bind(&mut d.lsq_dcache_load_resp, &load_resp_sink, LoadRespSink::recv_ref());
        bind(&mut d.lsq_dcache_store_resp, &store_resp_sink, StoreRespSink::recv_ref());
        bind(&mut d.lsq_dcache_va_probe_resp, &probe_resp_sink, ProbeRespSink::recv_ref());
        bind(&mut d.l1d_pl2_load_req, &pl2_load_sink, Pl2LoadSink::recv_ref());
        bind(&mut d.l1d_pl2_store_req, &pl2_store_sink, Pl2StoreSink::recv_ref());
        bind(&mut d.cache_ctrl_ack, &ack_sink, AckSink::recv_ref());
        bind(&mut d.evict_notify, &evict_sink, EvictSink::recv_ref());
    }
    // Monitor taps on every DUT output caller (before elaborate).
    let mut taps = Taps {
        load_req: None,
        store_req: None,
        load_resp: Some(sim.tap(&dut.borrow().lsq_dcache_load_resp.clone(), "load_resp")),
        store_resp: Some(sim.tap(&dut.borrow().lsq_dcache_store_resp.clone(), "store_resp")),
        probe_resp: Some(sim.tap(&dut.borrow().lsq_dcache_va_probe_resp.clone(), "probe_resp")),
        pl2_load_req: Some(sim.tap(&dut.borrow().l1d_pl2_load_req.clone(), "pl2_load_req")),
        pl2_store_req: Some(sim.tap(&dut.borrow().l1d_pl2_store_req.clone(), "pl2_store_req")),
        ack: Some(sim.tap(&dut.borrow().cache_ctrl_ack.clone(), "ack")),
        evict: Some(sim.tap(&dut.borrow().evict_notify.clone(), "evict")),
    };

    macro_rules! agent {
        ($name:literal, $req:ty, $callee:ident) => {{
            let mut caller = Caller::<$req, ()>::unbound();
            bind(&mut caller, &dut, Dut::$callee());
            let ext = sim.declare_external(&caller);
            let seqr = Sequencer::<$req, ()>::new($name);
            let tap = sim.tap(&caller, $name);
            let agent = Agent { name: $name, ext, caller, seqr: seqr.clone() };
            (seqr, Box::new(agent) as Box<dyn Component>, tap)
        }};
    }
    let (load_seqr, a1, tap_load_req) = agent!("load_driver", LoadToDCacheReq, lsq_dcache_load_pa_req_ref);
    let (store_seqr, a2, tap_store_req) = agent!("store_driver", StoreToDCacheReq, lsq_dcache_store_pa_req_ref);
    let (probe_req_seqr, a3, _tap_a3) = agent!("probe_req_driver", VAProbeReq, lsq_dcache_va_probe_req_ref);
    let (probe_pa_seqr, a4, _tap_a4) = agent!("probe_pa_driver", VAProbePA, lsq_dcache_va_probe_pa_ref);
    let (probe_cancel_seqr, a5, _tap_a5) =
        agent!("probe_cancel_driver", VAProbeCancel, lsq_dcache_va_probe_cancel_ref);
    let (pl2_load_resp_seqr, a6, _tap_a6) =
        agent!("pl2_load_resp_driver", L1DPL2LoadResp, l1d_pl2_load_resp_ref);
    let (pl2_store_resp_seqr, a7, _tap_a7) =
        agent!("pl2_store_resp_driver", L1DPL2StoreResp, l1d_pl2_store_resp_ref);
    let (refill_seqr, a8, _tap_a8) = agent!("refill_driver", PL2RefillPush, pl2_refill_push_ref);
    let (ctrl_seqr, a9, _tap_a9) = agent!("ctrl_driver", CacheCtrlCmd, cache_ctrl_cmd_ref);

    taps.load_req = Some(tap_load_req);
    taps.store_req = Some(tap_store_req);
    let mut sbuf_empty = Caller::<(), bool>::unbound();
    bind(&mut sbuf_empty, &dut, Dut::sbuf_empty_ref());
    sim.declare_external(&sbuf_empty);
    sim.elaborate().expect("elaborate L1DCacheCL UVM env");

    let shared = Shared::new();
    let handles = Handles {
        shared: shared.clone(),
        load_seqr,
        store_seqr,
        probe_req_seqr,
        probe_pa_seqr,
        probe_cancel_seqr,
        pl2_load_resp_seqr,
        pl2_store_resp_seqr,
        refill_seqr,
        ctrl_seqr,
        pl2_store_sink,
        load_resp_sink,
        store_resp_sink,
        probe_resp_sink,
        pl2_load_sink,
        ack_sink,
        evict_sink,
        dut,
        sbuf_empty,
    };
    let env = Env {
        agents: vec![a1, a2, a3, a4, a5, a6, a7, a8, a9],
        taps,
        handles,
        scenario,
    };
    let result = run_test(
        name,
        &mut sim,
        env,
        RunConfig::new().seed(seed).timeout_cycles(20_000).drain_cycles(40),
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

/// Framework gap workaround: ratchet-verify has no async
/// send-one-item-and-wait-acceptance helper across sequencers, so a
/// virtual sequence spawns a one-item sub-sequence per item and polls
/// its completion flag (see test plan record, framework gaps).
fn send_async<Req: Clone + 'static>(
    ctx: &Ctx,
    seqr: Sequencer<Req, ()>,
    req: Req,
) -> Rc<Cell<bool>> {
    let done = Rc::new(Cell::new(false));
    let done2 = done.clone();
    ctx.start_sequence(
        "item",
        seq_fn(move |mut s: SeqCtx<Req, ()>| async move {
            let id = s.finish_item(req);
            s.get_response(id).await;
            done2.set(true);
        }),
        seqr,
    );
    done
}

async fn send<Req: Clone + 'static>(ctx: &Ctx, seqr: Sequencer<Req, ()>, req: Req) {
    let done = send_async(ctx, seqr, req);
    while !done.get() {
        ctx.next_cycle().await;
    }
}

fn line_seed(line: u64) -> CacheLineBytes {
    let mut b = CACHE_LINE_ZERO;
    for i in 0..64 {
        b[i] = ((line >> 6) as u8).wrapping_mul(37).wrapping_add(i as u8);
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

fn load_req(addr: u64, size: u8, idx: usize) -> LoadToDCacheReq {
    LoadToDCacheReq {
        paddr: addr,
        size,
        idx,
        memory_type: MEM_TYPE_CACHEABLE,
        cflow_hint: idx,
        ..LoadToDCacheReq::default()
    }
}
fn store_req(addr: u64, size: u8, data: u64, idx: usize) -> StoreToDCacheReq {
    StoreToDCacheReq {
        phys_addr: addr,
        size,
        data,
        cbo_type: CBO_NONE,
        idx,
        memory_type: MEM_TYPE_CACHEABLE,
        ..StoreToDCacheReq::default()
    }
}

fn expect_load(ctx: &Ctx, h: &Handles, idx: usize, frag: bool, val: LoadVal) {
    h.shared.load_board.borrow_mut().write_expected(ctx, (idx, frag), val);
}
fn expect_store(ctx: &Ctx, h: &Handles, idx: usize, frag: bool, val: StoreVal) {
    h.shared.store_board.borrow_mut().write_expected(ctx, (idx, frag), val);
}

async fn wait_load_resp(ctx: &Ctx, h: &Handles, n: usize) {
    let sh = h.shared.clone();
    wait_until(ctx, "load resp count", 200, move || sh.load_resp.borrow().len() >= n).await;
}
async fn wait_store_resp(ctx: &Ctx, h: &Handles, n: usize) {
    let sh = h.shared.clone();
    wait_until(ctx, "store resp count", 200, move || sh.store_resp.borrow().len() >= n).await;
}
async fn wait_pl2_load_req(ctx: &Ctx, h: &Handles, n: usize) {
    let sh = h.shared.clone();
    wait_until(ctx, "pl2 load req count", 200, move || sh.pl2_load_req.borrow().len() >= n).await;
}

// ---------------------------------------------------------------- directed core
fn directed_core(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let sh = h.shared.clone();
        ctx.wait_cycles(2).await;

        // A. Refill install + resident hit (spec 3.4, 3.1), peek (1.16),
        //    sbuf_empty (1.17).
        send(&ctx, h.refill_seqr.clone(), PL2RefillPush { line_addr: 0x2000, line_data: line_seed(0x2000) }).await;
        sh.op("refill");
        ctx.wait_cycles(3).await;
        check(&ctx, h.sbuf_empty.call(()), "sbuf_empty must be true with no live entry".into());
        {
            let peek = h.dut.borrow().peek_line(0x2000);
            check(&ctx, peek.map(|(d, m)| d == line_seed(0x2000) && m == u64::MAX).unwrap_or(false),
                "peek_line must return resident line with full cover mask".into());
            sh.op("peek_line");
        }
        expect_load(&ctx, &h, 1, false, (extract(&line_seed(0x2000), 0, 4), 0, false, DCACHE_BEAT_ZERO));
        sh.op("load_hit");
        send(&ctx, h.load_seqr.clone(), load_req(0x2000, 4, 1)).await;
        wait_load_resp(&ctx, &h, 1).await;

        // B. Cacheable miss forwards want_refill=1 (1.8/3.1); PL2 resp
        //    relay does not allocate (3.5); refill push then hits.
        expect_load(&ctx, &h, 2, false, (extract(&line_seed(0x2100), 0, 4), 0, false, DCACHE_BEAT_ZERO));
        sh.op("load_miss");
        send(&ctx, h.load_seqr.clone(), load_req(0x2100, 4, 2)).await;
        wait_pl2_load_req(&ctx, &h, 1).await;
        check(&ctx, sh.pl2_load_req.borrow()[0].want_refill, "cacheable miss must set want_refill".into());
        send(&ctx, h.pl2_load_resp_seqr.clone(), L1DPL2LoadResp {
            idx: 2, data: extract(&line_seed(0x2100), 0, 4), phys_addr: 0x2100, size: 4,
            cflow_hint: 2, ..L1DPL2LoadResp::default()
        }).await;
        wait_load_resp(&ctx, &h, 2).await;
        let mut req3 = load_req(0x2100, 4, 3);
        req3.is_frag1 = true;
        expect_load(&ctx, &h, 3, true, (extract(&line_seed(0x2100), 0, 4), 0, false, DCACHE_BEAT_ZERO));
        send(&ctx, h.load_seqr.clone(), req3).await;
        wait_pl2_load_req(&ctx, &h, 2).await;
        check(&ctx, sh.pl2_load_req.borrow()[1].is_frag1, "frag1 key must be preserved to PL2".into());
        send(&ctx, h.pl2_load_resp_seqr.clone(), L1DPL2LoadResp {
            idx: 3, is_frag1: true, data: extract(&line_seed(0x2100), 0, 4),
            phys_addr: 0x2100, size: 4, cflow_hint: 3, ..L1DPL2LoadResp::default()
        }).await;
        wait_load_resp(&ctx, &h, 3).await;
        send(&ctx, h.refill_seqr.clone(), PL2RefillPush { line_addr: 0x2100, line_data: line_seed(0x2100) }).await;
        ctx.wait_cycles(3).await;
        expect_load(&ctx, &h, 4, false, (extract(&line_seed(0x2100), 8, 8), 0, false, DCACHE_BEAT_ZERO));
        send(&ctx, h.load_seqr.clone(), load_req(0x2108, 8, 4)).await;
        wait_load_resp(&ctx, &h, 4).await;

        // C. Third line in set 0 evicts a clean victim, one departure
        //    notice (3.7, 2.2 tree victim after touches above).
        send(&ctx, h.refill_seqr.clone(), PL2RefillPush { line_addr: 0x2200, line_data: line_seed(0x2200) }).await;
        sh.op("refill_evict");
        let sh2 = sh.clone();
        wait_until(&ctx, "evict notify", 100, move || sh2.evict.borrow().len() >= 1).await;
        check(&ctx, sh.evict.borrow()[0].line_addr == 0x2000,
            format!("expected eviction of 0x2000, got {:#x}", sh.evict.borrow()[0].line_addr));
        expect_load(&ctx, &h, 5, false, (extract(&line_seed(0x2200), 0, 4), 0, false, DCACHE_BEAT_ZERO));
        send(&ctx, h.load_seqr.clone(), load_req(0x2200, 4, 5)).await;
        wait_load_resp(&ctx, &h, 5).await;

        // D. Sbuffer absorb, full-cover load without PL2 traffic,
        //    partial-cover overlay on PL2 relay, merge, masked drain
        //    (3.9 ranks 1-3, 1.10 drain form).
        h.pl2_store_sink.borrow_mut().stall = true;
        expect_store(&ctx, &h, 10, false, (0, false));
        sh.op("store_absorb");
        send(&ctx, h.store_seqr.clone(), store_req(0x2304, 4, 0xAABB_CCDD, 10)).await;
        wait_store_resp(&ctx, &h, 1).await;
        check(&ctx, !h.sbuf_empty.call(()), "sbuf_empty must be false with a live entry".into());
        let reqs_before = sh.pl2_load_req.borrow().len();
        expect_load(&ctx, &h, 11, false, (0xAABB_CCDD, 0, false, DCACHE_BEAT_ZERO));
        sh.op("load_sbuf_full");
        send(&ctx, h.load_seqr.clone(), load_req(0x2304, 4, 11)).await;
        wait_load_resp(&ctx, &h, 6).await;
        check(&ctx, sh.pl2_load_req.borrow().len() == reqs_before,
            "full Sbuffer coverage must not issue a PL2 load".into());
        expect_load(&ctx, &h, 12, false, (0xCCDD_3344, 0, false, DCACHE_BEAT_ZERO));
        sh.op("load_sbuf_partial");
        send(&ctx, h.load_seqr.clone(), load_req(0x2302, 4, 12)).await;
        wait_pl2_load_req(&ctx, &h, reqs_before + 1).await;
        send(&ctx, h.pl2_load_resp_seqr.clone(), L1DPL2LoadResp {
            idx: 12, data: 0x1122_3344, phys_addr: 0x2302, size: 4, cflow_hint: 12,
            ..L1DPL2LoadResp::default()
        }).await;
        wait_load_resp(&ctx, &h, 7).await;
        let mut merge = store_req(0x2308, 4, 0x0102_0304, 13);
        merge.is_frag1 = true;
        expect_store(&ctx, &h, 13, true, (0, false));
        sh.op("store_merge");
        send(&ctx, h.store_seqr.clone(), merge).await;
        wait_store_resp(&ctx, &h, 2).await;
        let drains_before = sh.pl2_store_req.borrow().len();
        h.pl2_store_sink.borrow_mut().stall = false;
        let sh2 = sh.clone();
        wait_until(&ctx, "sbuffer drain", 100, move || sh2.pl2_store_req.borrow().len() > drains_before).await;
        {
            let d = sh.pl2_store_req.borrow()[drains_before];
            check(&ctx, d.phys_addr == 0x2300 && d.line_mask == 0xFF0 && d.cbo_type == CBO_NONE,
                format!("drain form wrong: addr {:#x} mask {:#x}", d.phys_addr, d.line_mask));
            check(&ctx, extract(&d.line_data, 4, 8) == 0x0102_0304_AABB_CCDD,
                "drain must carry merged bytes in line order".into());
        }
        ctx.wait_cycles(4).await;
        check(&ctx, h.sbuf_empty.call(()), "sbuffer must empty after drain".into());

        // E. Bank-mapped load hit and bank-mapped store absorb (3.1).
        send(&ctx, h.refill_seqr.clone(), PL2RefillPush { line_addr: 0x2040, line_data: line_seed(0x2040) }).await;
        ctx.wait_cycles(3).await;
        let bm = bank_map(&[(0, 0), (1, 1), (2, 2)]);
        let mut bload = load_req(0x2040, 16, 20);
        bload.use_bank_map = true;
        bload.bank_map = bm;
        expect_load(&ctx, &h, 20, false,
            (extract(&line_seed(0x2040), 0, 16), 0, false, beat_of(&line_seed(0x2040), &bm)));
        sh.op("load_bankmap");
        send(&ctx, h.load_seqr.clone(), bload).await;
        wait_load_resp(&ctx, &h, 8).await;

        h.pl2_store_sink.borrow_mut().stall = true;
        let mut bstore = store_req(0x2080, 16, 0, 21);
        bstore.use_bank_map = true;
        bstore.bank_map = bm;
        bstore.beat_data[0] = 0xA0;
        bstore.beat_data[1] = 0xA1;
        bstore.beat_data[2] = 0xA2;
        expect_store(&ctx, &h, 21, false, (0, false));
        sh.op("store_bankmap");
        send(&ctx, h.store_seqr.clone(), bstore).await;
        wait_store_resp(&ctx, &h, 3).await;
        let mut bload2 = load_req(0x2080, 16, 22);
        bload2.use_bank_map = true;
        bload2.bank_map = bm;
        let mut exp_beat = DCACHE_BEAT_ZERO;
        exp_beat[0] = 0xA0; exp_beat[1] = 0xA1; exp_beat[2] = 0xA2;
        expect_load(&ctx, &h, 22, false, (0xA0, 0, false, exp_beat));
        send(&ctx, h.load_seqr.clone(), bload2).await;
        wait_load_resp(&ctx, &h, 9).await;
        h.pl2_store_sink.borrow_mut().stall = false;
        ctx.wait_cycles(6).await;

        // F. NC / IO / exclusive bypass (3.1 last row, 3.2 ordered path).
        for (idx, mem, label) in [(23usize, MEM_TYPE_NC, "load_nc"), (24, MEM_TYPE_IO, "load_io")] {
            let mut r = load_req(0x3000, 4, idx);
            r.memory_type = mem;
            expect_load(&ctx, &h, idx, false, (0xCAFE_0000 + idx as u64, 0, false, DCACHE_BEAT_ZERO));
            sh.op(label);
            let before = sh.pl2_load_req.borrow().len();
            send(&ctx, h.load_seqr.clone(), r).await;
            wait_pl2_load_req(&ctx, &h, before + 1).await;
            let fwd = sh.pl2_load_req.borrow()[before];
            check(&ctx, !fwd.want_refill && fwd.memory_type == mem,
                "NC/IO load must forward with want_refill=0".into());
            send(&ctx, h.pl2_load_resp_seqr.clone(), L1DPL2LoadResp {
                idx, data: 0xCAFE_0000 + idx as u64, phys_addr: 0x3000, size: 4,
                cflow_hint: idx, ..L1DPL2LoadResp::default()
            }).await;
        }
        wait_load_resp(&ctx, &h, 11).await;

        let mut nc_store = store_req(0x3004, 4, 0x1234_5678, 25);
        nc_store.memory_type = MEM_TYPE_NC;
        expect_store(&ctx, &h, 25, false, (0, false));
        sh.op("store_nc");
        let before = sh.pl2_store_req.borrow().len();
        send(&ctx, h.store_seqr.clone(), nc_store).await;
        let sh2 = sh.clone();
        wait_until(&ctx, "nc store beat", 100, move || sh2.pl2_store_req.borrow().len() > before).await;
        check(&ctx, sh.pl2_store_req.borrow()[before].line_mask == 0,
            "ordered store beat must carry line_mask=0 (1.10)".into());
        send(&ctx, h.pl2_store_resp_seqr.clone(),
            L1DPL2StoreResp { idx: 25, is_frag1: false, fault: 0, exok: false }).await;
        wait_store_resp(&ctx, &h, 4).await;

        let mut excl_load = load_req(0x2040, 4, 26);
        excl_load.excl = true;
        expect_load(&ctx, &h, 26, false, (0x99, 0, true, DCACHE_BEAT_ZERO));
        sh.op("load_excl");
        let before = sh.pl2_load_req.borrow().len();
        send(&ctx, h.load_seqr.clone(), excl_load).await;
        wait_pl2_load_req(&ctx, &h, before + 1).await;
        let fwd = sh.pl2_load_req.borrow()[before];
        check(&ctx, fwd.excl && !fwd.want_refill,
            "exclusive load must bypass resident hit to PL2, want_refill=0".into());
        send(&ctx, h.pl2_load_resp_seqr.clone(), L1DPL2LoadResp {
            idx: 26, data: 0x99, phys_addr: 0x2040, size: 4, cflow_hint: 26, exok: true,
            ..L1DPL2LoadResp::default()
        }).await;
        wait_load_resp(&ctx, &h, 12).await;

        let mut excl_store = store_req(0x2040, 4, 0x55, 27);
        excl_store.excl = true;
        // Spec 1.10/1.11 (F4): excl rides the ordered beat and the
        // PL2 exok verdict relays to the store response.
        expect_store(&ctx, &h, 27, false, (0, true));
        sh.op("store_excl");
        let before = sh.pl2_store_req.borrow().len();
        send(&ctx, h.store_seqr.clone(), excl_store).await;
        let sh2 = sh.clone();
        wait_until(&ctx, "excl store beat", 100, move || sh2.pl2_store_req.borrow().len() > before).await;
        check(&ctx, sh.pl2_store_req.borrow()[before].line_mask == 0
                && sh.pl2_store_req.borrow()[before].excl,
            "exclusive store must take ordered path carrying excl, not absorb".into());
        send(&ctx, h.pl2_store_resp_seqr.clone(),
            L1DPL2StoreResp { idx: 27, is_frag1: false, fault: 0, exok: true }).await;
        wait_store_resp(&ctx, &h, 5).await;

        // G. Store-port CBO clean/flush and CacheCtrl ack/evict (3.6/3.7).
        send(&ctx, h.refill_seqr.clone(), PL2RefillPush { line_addr: 0x20C0, line_data: line_seed(0x20C0) }).await;
        ctx.wait_cycles(3).await;
        for (idx, cbo, label) in [(30usize, CBO_CLEAN, "cbo_clean"), (32, CBO_FLUSH, "cbo_flush")] {
            let mut s = store_req(0x20C0, 64, 0, idx);
            s.cbo_type = cbo;
            expect_store(&ctx, &h, idx, false, (0, false));
            sh.op(label);
            let before = sh.pl2_store_req.borrow().len();
            send(&ctx, h.store_seqr.clone(), s).await;
            let sh2 = sh.clone();
            wait_until(&ctx, "cbo beat", 100, move || sh2.pl2_store_req.borrow().len() > before).await;
            check(&ctx, sh.pl2_store_req.borrow()[before].cbo_type == cbo,
                "store-port maintenance must forward one PL2 beat".into());
            send(&ctx, h.pl2_store_resp_seqr.clone(),
                L1DPL2StoreResp { idx, is_frag1: false, fault: 0, exok: false }).await;
            if cbo == CBO_CLEAN {
                // Clean preserves the resident copy.
                expect_load(&ctx, &h, 31, false,
                    (extract(&line_seed(0x20C0), 0, 4), 0, false, DCACHE_BEAT_ZERO));
                send(&ctx, h.load_seqr.clone(), load_req(0x20C0, 4, 31)).await;
                wait_load_resp(&ctx, &h, 13).await;
            }
        }
        wait_store_resp(&ctx, &h, 7).await;
        check(&ctx, sh.evict.borrow().iter().any(|e| e.line_addr == 0x20C0),
            "flush of resident line must emit one departure notice".into());

        let acks_before = sh.ack.borrow().len();
        sh.op("cbo_inval");
        send(&ctx, h.ctrl_seqr.clone(), CacheCtrlCmd { op: CBO_INVAL, line_addr: 0x2040, tag: 7 }).await;
        let sh2 = sh.clone();
        wait_until(&ctx, "ctrl ack", 100, move || sh2.ack.borrow().len() > acks_before).await;
        check(&ctx, sh.ack.borrow()[acks_before].tag == 7, "ack must return command tag".into());
        check(&ctx, sh.evict.borrow().iter().any(|e| e.line_addr == 0x2040),
            "ctrl inval of resident line must emit departure".into());
        // Clean of an absent line: ack, no departure.
        let evicts_before = sh.evict.borrow().len();
        send(&ctx, h.ctrl_seqr.clone(), CacheCtrlCmd { op: CBO_CLEAN, line_addr: 0x2FC0, tag: 8 }).await;
        let sh2 = sh.clone();
        wait_until(&ctx, "ctrl clean ack", 100, move || sh2.ack.borrow().len() > acks_before + 1).await;
        ctx.wait_cycles(3).await;
        check(&ctx, sh.evict.borrow().len() == evicts_before,
            "absent line must cause no departure notice (3.7)".into());

        // H. Dual INVAL same cycle drops both Sbuffer entries (3.6).
        h.pl2_store_sink.borrow_mut().stall = true;
        for (idx, addr) in [(40usize, 0x2500u64), (41, 0x2540)] {
            expect_store(&ctx, &h, idx, false, (0, false));
            send(&ctx, h.store_seqr.clone(), store_req(addr, 4, 0x11, idx)).await;
        }
        wait_store_resp(&ctx, &h, 9).await;
        let mut inval = store_req(0x2500, 64, 0, 42);
        inval.cbo_type = CBO_INVAL;
        expect_store(&ctx, &h, 42, false, (0, false));
        sh.op("dual_inval");
        let acks_before = sh.ack.borrow().len();
        let beats_before = sh.pl2_store_req.borrow().len();
        let d1 = send_async(&ctx, h.store_seqr.clone(), inval);
        let d2 = send_async(&ctx, h.ctrl_seqr.clone(),
            CacheCtrlCmd { op: CBO_INVAL, line_addr: 0x2540, tag: 9 });
        h.pl2_store_sink.borrow_mut().stall = false;
        while !d1.get() || !d2.get() {
            ctx.next_cycle().await;
        }
        let sh2 = sh.clone();
        wait_until(&ctx, "dual inval ack", 100, move || sh2.ack.borrow().len() > acks_before).await;
        send(&ctx, h.pl2_store_resp_seqr.clone(),
            L1DPL2StoreResp { idx: 42, is_frag1: false, fault: 0, exok: false }).await;
        wait_store_resp(&ctx, &h, 10).await;
        ctx.wait_cycles(6).await;
        check(&ctx, h.sbuf_empty.call(()), "dual INVAL must drop both Sbuffer entries".into());
        check(&ctx, sh.pl2_store_req.borrow()[beats_before..]
                .iter().all(|r| r.line_mask == 0),
            "dropped entries must not drain after INVAL".into());

        // I. Fault relay supplies no usable data (1.6/3.5).
        expect_load(&ctx, &h, 50, false, (0, 5, false, DCACHE_BEAT_ZERO));
        sh.op("fault_relay");
        let before = sh.pl2_load_req.borrow().len();
        send(&ctx, h.load_seqr.clone(), load_req(0x2600, 4, 50)).await;
        wait_pl2_load_req(&ctx, &h, before + 1).await;
        let mut beat = DCACHE_BEAT_ZERO;
        beat[0] = 0xEE;
        send(&ctx, h.pl2_load_resp_seqr.clone(), L1DPL2LoadResp {
            idx: 50, data: 0xDEAD_BEEF, fault: 5, phys_addr: 0x2600, size: 4,
            cflow_hint: 50, beat_data: beat, ..L1DPL2LoadResp::default()
        }).await;
        wait_load_resp(&ctx, &h, 14).await;

        // J. Legacy VA probe hit/miss/cancel.
        send(&ctx, h.refill_seqr.clone(), PL2RefillPush { line_addr: 0x2640, line_data: line_seed(0x2640) }).await;
        ctx.wait_cycles(3).await;
        sh.probe_board.borrow_mut().write_expected(&ctx, 1, (true, extract(&line_seed(0x2640), 0, 8)));
        sh.op("probe_hit");
        send(&ctx, h.probe_req_seqr.clone(), VAProbeReq { tag: 1, vaddr: 0x2640, memory_type: 0 }).await;
        ctx.wait_cycles(2).await;
        send(&ctx, h.probe_pa_seqr.clone(),
            VAProbePA { tag: 1, paddr: 0x2640, memory_type: MEM_TYPE_CACHEABLE }).await;
        sh.probe_board.borrow_mut().write_expected(&ctx, 2, (false, 0));
        sh.op("probe_cancel");
        send(&ctx, h.probe_req_seqr.clone(), VAProbeReq { tag: 2, vaddr: 0x2680, memory_type: 0 }).await;
        ctx.wait_cycles(2).await;
        send(&ctx, h.probe_cancel_seqr.clone(), VAProbeCancel { tag: 2 }).await;
        sh.probe_board.borrow_mut().write_expected(&ctx, 3, (false, 0));
        sh.op("probe_miss");
        send(&ctx, h.probe_req_seqr.clone(), VAProbeReq { tag: 3, vaddr: 0x2680, memory_type: 0 }).await;
        ctx.wait_cycles(2).await;
        send(&ctx, h.probe_pa_seqr.clone(),
            VAProbePA { tag: 3, paddr: 0x2680, memory_type: MEM_TYPE_CACHEABLE }).await;
        let sh2 = sh.clone();
        wait_until(&ctx, "probe resps", 100, move || sh2.probe_resp.borrow().len() >= 3).await;

        // K. Full-block CBO.ZERO absorb + zero load + full-mask drain.
        h.pl2_store_sink.borrow_mut().stall = true;
        let mut zero = store_req(0x2700, 64, 0, 60);
        zero.cbo_type = CBO_ZERO;
        expect_store(&ctx, &h, 60, false, (0, false));
        sh.op("store_zero");
        send(&ctx, h.store_seqr.clone(), zero).await;
        wait_store_resp(&ctx, &h, 11).await;
        expect_load(&ctx, &h, 61, false, (0, 0, false, DCACHE_BEAT_ZERO));
        send(&ctx, h.load_seqr.clone(), load_req(0x2700, 8, 61)).await;
        wait_load_resp(&ctx, &h, 15).await;
        h.pl2_store_sink.borrow_mut().stall = false;
        ctx.wait_cycles(6).await;

        // L. Same-cycle FLUSH suppresses refill; load then misses (3.4/6.2).
        sh.op("refill_suppressed");
        let acks_before = sh.ack.borrow().len();
        let d1 = send_async(&ctx, h.refill_seqr.clone(),
            PL2RefillPush { line_addr: 0x2740, line_data: line_seed(0x2740) });
        let d2 = send_async(&ctx, h.ctrl_seqr.clone(),
            CacheCtrlCmd { op: CBO_FLUSH, line_addr: 0x2740, tag: 10 });
        while !d1.get() || !d2.get() {
            ctx.next_cycle().await;
        }
        let sh2 = sh.clone();
        wait_until(&ctx, "flush ack", 100, move || sh2.ack.borrow().len() > acks_before).await;
        ctx.wait_cycles(3).await;
        expect_load(&ctx, &h, 62, false, (extract(&line_seed(0x2740), 0, 4), 0, false, DCACHE_BEAT_ZERO));
        let before = sh.pl2_load_req.borrow().len();
        send(&ctx, h.load_seqr.clone(), load_req(0x2740, 4, 62)).await;
        wait_pl2_load_req(&ctx, &h, before + 1).await;
        send(&ctx, h.pl2_load_resp_seqr.clone(), L1DPL2LoadResp {
            idx: 62, data: extract(&line_seed(0x2740), 0, 4), phys_addr: 0x2740, size: 4,
            cflow_hint: 62, ..L1DPL2LoadResp::default()
        }).await;
        wait_load_resp(&ctx, &h, 16).await;
        ctx.wait_cycles(6).await;
    })
}

// ---------------------------------------------------------------- sbuffer ordering
fn sbuffer_order(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let sh = h.shared.clone();
        ctx.wait_cycles(2).await;
        h.pl2_store_sink.borrow_mut().stall = true;
        // Fill all 4 entries.
        for (i, la) in [0x2000u64, 0x2100, 0x2200, 0x2300].iter().enumerate() {
            expect_store(&ctx, &h, i, false, (0, false));
            send(&ctx, h.store_seqr.clone(), store_req(*la, 4, 0x10 + i as u64, i)).await;
        }
        wait_store_resp(&ctx, &h, 4).await;
        // Full buffer still accepts an eligible merge (3.9).
        expect_store(&ctx, &h, 9, false, (0, false));
        sh.op("full_sbuf_merge");
        send(&ctx, h.store_seqr.clone(), store_req(0x2004, 4, 0xAABB_CCDD, 9)).await;
        wait_store_resp(&ctx, &h, 5).await;
        // New-line alloc holds; same-line load holds with it (3.9).
        expect_store(&ctx, &h, 10, false, (0, false));
        sh.op("held_alloc");
        let held_store = send_async(&ctx, h.store_seqr.clone(), store_req(0x2400, 4, 0x1234_5678, 10));
        expect_load(&ctx, &h, 11, false, (0x1234_5678, 0, false, DCACHE_BEAT_ZERO));
        let held_load = send_async(&ctx, h.load_seqr.clone(), load_req(0x2400, 4, 11));
        ctx.wait_cycles(6).await;
        check(&ctx, sh.store_resp.borrow().len() == 5,
            "held alloc must not complete while Sbuffer is full".into());
        check(&ctx, sh.load_resp.borrow().is_empty() && sh.pl2_load_req.borrow().is_empty(),
            "same-line load must hold with blocked older store".into());
        h.pl2_store_sink.borrow_mut().stall = false;
        wait_store_resp(&ctx, &h, 6).await;
        wait_load_resp(&ctx, &h, 1).await;
        while !held_store.get() || !held_load.get() {
            ctx.next_cycle().await;
        }
        check(&ctx, sh.pl2_store_req.borrow()[0].phys_addr == 0x2000
                && sh.pl2_store_req.borrow()[0].line_mask == 0xFF,
            "oldest eligible entry must drain first with merged mask".into());
        ctx.wait_cycles(10).await;

        // Barrier against a live entry drains it first (3.9); the
        // barrier entry is ordered and rejects a later merge.
        h.pl2_store_sink.borrow_mut().stall = true;
        expect_store(&ctx, &h, 20, false, (0, false));
        send(&ctx, h.store_seqr.clone(), store_req(0x2500, 4, 0xAAAA, 20)).await;
        expect_store(&ctx, &h, 21, false, (0, false));
        send(&ctx, h.store_seqr.clone(), store_req(0x2540, 4, 0xBBBB, 21)).await;
        wait_store_resp(&ctx, &h, 8).await;
        let mut barrier = store_req(0x2544, 4, 0xCCCC, 22);
        barrier.barrier = true;
        expect_store(&ctx, &h, 22, false, (0, false));
        sh.op("store_barrier");
        let held_barrier = send_async(&ctx, h.store_seqr.clone(), barrier);
        ctx.wait_cycles(5).await;
        check(&ctx, sh.store_resp.borrow().len() == 8,
            "barrier must hold until the live entry drains".into());
        h.pl2_store_sink.borrow_mut().stall = false;
        wait_store_resp(&ctx, &h, 9).await;
        while !held_barrier.get() {
            ctx.next_cycle().await;
        }
        ctx.wait_cycles(8).await;

        // Ordered entry rejects merge (3.9).
        h.pl2_store_sink.borrow_mut().stall = true;
        let mut barrier2 = store_req(0x2600, 4, 0xEEEE, 23);
        barrier2.barrier = true;
        expect_store(&ctx, &h, 23, false, (0, false));
        send(&ctx, h.store_seqr.clone(), barrier2).await;
        wait_store_resp(&ctx, &h, 10).await;
        expect_store(&ctx, &h, 24, false, (0, false));
        sh.op("ordered_reject_merge");
        let held_merge = send_async(&ctx, h.store_seqr.clone(), store_req(0x2608, 4, 0xDDDD, 24));
        ctx.wait_cycles(5).await;
        check(&ctx, sh.store_resp.borrow().len() == 10,
            "later store must not merge into an ordered entry".into());
        h.pl2_store_sink.borrow_mut().stall = false;
        wait_store_resp(&ctx, &h, 11).await;
        while !held_merge.get() {
            ctx.next_cycle().await;
        }
        ctx.wait_cycles(10).await;

        // Maintenance prerequisite drains before an older eligible
        // entry (3.9 scheduler): A is older, M is the CLEAN target.
        h.pl2_store_sink.borrow_mut().stall = true;
        expect_store(&ctx, &h, 25, false, (0, false));
        send(&ctx, h.store_seqr.clone(), store_req(0x2580, 4, 0x1111, 25)).await;
        expect_store(&ctx, &h, 26, false, (0, false));
        send(&ctx, h.store_seqr.clone(), store_req(0x2640, 4, 0x7777, 26)).await;
        wait_store_resp(&ctx, &h, 13).await;
        sh.op("drain_maint_prio");
        let drains_before = sh.pl2_store_req.borrow().len();
        let acks_before = sh.ack.borrow().len();
        let ctrl_done = send_async(&ctx, h.ctrl_seqr.clone(),
            CacheCtrlCmd { op: CBO_CLEAN, line_addr: 0x2640, tag: 3 });
        ctx.wait_cycles(4).await;
        h.pl2_store_sink.borrow_mut().stall = false;
        let sh2 = sh.clone();
        wait_until(&ctx, "maint drain", 100, move || sh2.pl2_store_req.borrow().len() > drains_before).await;
        check(&ctx, sh.pl2_store_req.borrow()[drains_before].phys_addr == 0x2640,
            format!("maintenance prerequisite must drain first, got {:#x}",
                sh.pl2_store_req.borrow()[drains_before].phys_addr));
        let sh2 = sh.clone();
        wait_until(&ctx, "clean ack", 100, move || sh2.ack.borrow().len() > acks_before).await;
        while !ctrl_done.get() {
            ctx.next_cycle().await;
        }
        ctx.wait_cycles(8).await;
    })
}

// ---------------------------------------------------------------- spec divergence probes
// Each asserts the spec text; a failure is a DUT/spec finding, not a
// test bug. See the test plan record for file/line evidence.

/// Spec 3.1/3.5: NC and exclusive reads bypass the Sbuffer; the relay
/// overlay applies to a successful cacheable load. A buffered byte
/// must not replace the system byte on an NC response.
fn spec_nc_relay_no_sbuf_overlay(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let sh = h.shared.clone();
        ctx.wait_cycles(2).await;
        h.pl2_store_sink.borrow_mut().stall = true;
        expect_store(&ctx, &h, 1, false, (0, false));
        send(&ctx, h.store_seqr.clone(), store_req(0x2000, 4, 0xAABB_CCDD, 1)).await;
        wait_store_resp(&ctx, &h, 1).await;
        let mut r = load_req(0x2000, 4, 2);
        r.memory_type = MEM_TYPE_NC;
        expect_load(&ctx, &h, 2, false, (0x1122_3344, 0, false, DCACHE_BEAT_ZERO));
        send(&ctx, h.load_seqr.clone(), r).await;
        wait_pl2_load_req(&ctx, &h, 1).await;
        send(&ctx, h.pl2_load_resp_seqr.clone(), L1DPL2LoadResp {
            idx: 2, data: 0x1122_3344, phys_addr: 0x2000, size: 4, cflow_hint: 2,
            ..L1DPL2LoadResp::default()
        }).await;
        wait_load_resp(&ctx, &h, 1).await;
        check(&ctx, sh.load_resp.borrow()[0].data == 0x1122_3344,
            format!("NC relay must not overlay Sbuffer bytes, got {:#x}",
                sh.load_resp.borrow()[0].data));
        sh.op("spec_nc_relay_no_overlay");
        h.pl2_store_sink.borrow_mut().stall = false;
        ctx.wait_cycles(6).await;
    })
}

/// Spec 3.6: ZERO supplies zero bytes for the selected span. A partial
/// ZERO must not absorb the payload data field.
fn spec_partial_zero_supplies_zero_bytes(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        ctx.wait_cycles(2).await;
        h.pl2_store_sink.borrow_mut().stall = true;
        let mut z = store_req(0x2004, 4, 0xDEAD_BEEF, 1);
        z.cbo_type = CBO_ZERO;
        expect_store(&ctx, &h, 1, false, (0, false));
        send(&ctx, h.store_seqr.clone(), z).await;
        wait_store_resp(&ctx, &h, 1).await;
        expect_load(&ctx, &h, 2, false, (0, 0, false, DCACHE_BEAT_ZERO));
        send(&ctx, h.load_seqr.clone(), load_req(0x2004, 4, 2)).await;
        wait_load_resp(&ctx, &h, 1).await;
        h.shared.op("spec_partial_zero");
        h.pl2_store_sink.borrow_mut().stall = false;
        ctx.wait_cycles(6).await;
    })
}

/// Spec 1.3/3.1: probe `hit` reports the verified line lookup;
/// Sbuffer coverage alone does not set `hit`, and the status carries
/// no load data.
fn spec_probe_hit_excludes_sbuf_coverage(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        ctx.wait_cycles(2).await;
        h.pl2_store_sink.borrow_mut().stall = true;
        expect_store(&ctx, &h, 1, false, (0, false));
        send(&ctx, h.store_seqr.clone(), store_req(0x2000, 8, 0x1122_3344_5566_7788, 1)).await;
        wait_store_resp(&ctx, &h, 1).await;
        h.shared.probe_board.borrow_mut().write_expected(&ctx, 1, (false, 0));
        send(&ctx, h.probe_req_seqr.clone(), VAProbeReq { tag: 1, vaddr: 0x2000, memory_type: 0 }).await;
        ctx.wait_cycles(2).await;
        send(&ctx, h.probe_pa_seqr.clone(),
            VAProbePA { tag: 1, paddr: 0x2000, memory_type: MEM_TYPE_CACHEABLE }).await;
        let sh = h.shared.clone();
        let sh2 = sh.clone();
        wait_until(&ctx, "probe resp", 100, move || sh2.probe_resp.borrow().len() >= 1).await;
        sh.op("spec_probe_excl_sbuf");
        h.pl2_store_sink.borrow_mut().stall = false;
        ctx.wait_cycles(6).await;
    })
}

/// Spec 3.2/3.9: a barrier store has release order; a younger store
/// must not drain to PL2 (the visibility point) before the ordered
/// barrier entry.
fn spec_younger_store_no_drain_before_barrier(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let sh = h.shared.clone();
        ctx.wait_cycles(2).await;
        h.pl2_store_sink.borrow_mut().stall = true;
        let mut barrier = store_req(0x2000, 4, 0xAAAA, 1);
        barrier.barrier = true;
        expect_store(&ctx, &h, 1, false, (0, false));
        send(&ctx, h.store_seqr.clone(), barrier).await;
        expect_store(&ctx, &h, 2, false, (0, false));
        send(&ctx, h.store_seqr.clone(), store_req(0x2100, 4, 0xBBBB, 2)).await;
        wait_store_resp(&ctx, &h, 2).await;
        h.pl2_store_sink.borrow_mut().stall = false;
        let sh2 = sh.clone();
        wait_until(&ctx, "first drain", 100, move || !sh2.pl2_store_req.borrow().is_empty()).await;
        check(&ctx, sh.pl2_store_req.borrow()[0].phys_addr == 0x2000,
            format!("younger store drained before ordered barrier entry: first drain {:#x}",
                sh.pl2_store_req.borrow()[0].phys_addr));
        sh.op("spec_barrier_order");
        ctx.wait_cycles(8).await;
    })
}


/// Spec 1.10/1.11 (F4): an ordered store or maintenance transfer
/// carries the store fields of 1.5 -- beat_data, bank_map,
/// use_bank_map and excl -- with line_mask = 0, and the PL2 store
/// response exok verdict relays to the LSQ store response (1.7)
/// unmodified. A drain write (1.10 first row) carries none of them.
fn spec_ordered_store_carries_fields_and_exok(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let sh = h.shared.clone();
        ctx.wait_cycles(2).await;

        // NC bank-mapped store: beat/bank_map/use_bank_map carried.
        let mut nc = store_req(0x3000, 16, 0, 1);
        nc.memory_type = MEM_TYPE_NC;
        nc.use_bank_map = true;
        nc.bank_map = bank_map(&[(0, 1), (3, 2), (15, 3)]);
        nc.beat_data = [0xA0, 0, 0, 0xA3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xAF];
        expect_store(&ctx, &h, 1, false, (0, false));
        let before = sh.pl2_store_req.borrow().len();
        send(&ctx, h.store_seqr.clone(), nc).await;
        let sh2 = sh.clone();
        wait_until(&ctx, "nc ordered beat", 100, move || sh2.pl2_store_req.borrow().len() > before).await;
        let fwd = sh.pl2_store_req.borrow()[before];
        check(&ctx, fwd.line_mask == 0 && fwd.memory_type == MEM_TYPE_NC
                && fwd.use_bank_map && fwd.bank_map == nc.bank_map
                && fwd.beat_data == nc.beat_data && !fwd.excl,
            format!("ordered NC store must carry beat/bank_map/use_bank_map/excl (1.10), got {fwd:?}"));
        send(&ctx, h.pl2_store_resp_seqr.clone(),
            L1DPL2StoreResp { idx: 1, is_frag1: false, fault: 0, exok: false }).await;
        wait_store_resp(&ctx, &h, 1).await;

        // Exclusive bank-mapped store (frag1): excl carried, and a
        // PL2 exok=1 verdict relays as exok=1, never hardcoded false.
        let mut excl = store_req(0x2040, 16, 0, 2);
        excl.is_frag1 = true;
        excl.excl = true;
        excl.use_bank_map = true;
        excl.bank_map = bank_map(&[(1, 0), (2, 1)]);
        excl.beat_data = [0, 0xB1, 0xB2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        expect_store(&ctx, &h, 2, true, (0, true));
        let before = sh.pl2_store_req.borrow().len();
        send(&ctx, h.store_seqr.clone(), excl).await;
        let sh2 = sh.clone();
        wait_until(&ctx, "excl ordered beat", 100, move || sh2.pl2_store_req.borrow().len() > before).await;
        let fwd = sh.pl2_store_req.borrow()[before];
        check(&ctx, fwd.line_mask == 0 && fwd.excl && fwd.is_frag1
                && fwd.use_bank_map && fwd.bank_map == excl.bank_map
                && fwd.beat_data == excl.beat_data,
            format!("ordered exclusive store must carry excl/beat/bank_map (1.10), got {fwd:?}"));
        send(&ctx, h.pl2_store_resp_seqr.clone(),
            L1DPL2StoreResp { idx: 2, is_frag1: true, fault: 0, exok: true }).await;
        wait_store_resp(&ctx, &h, 2).await;

        // Exclusive verdict exok=0 with a fault relays unmodified.
        let mut excl2 = store_req(0x2080, 4, 0x55, 3);
        excl2.excl = true;
        expect_store(&ctx, &h, 3, false, (7, false));
        let before = sh.pl2_store_req.borrow().len();
        send(&ctx, h.store_seqr.clone(), excl2).await;
        let sh2 = sh.clone();
        wait_until(&ctx, "excl2 ordered beat", 100, move || sh2.pl2_store_req.borrow().len() > before).await;
        check(&ctx, sh.pl2_store_req.borrow()[before].excl,
            "second exclusive store must carry excl (1.10)".into());
        send(&ctx, h.pl2_store_resp_seqr.clone(),
            L1DPL2StoreResp { idx: 3, is_frag1: false, fault: 7, exok: false }).await;
        wait_store_resp(&ctx, &h, 3).await;

        // Maintenance (CLEAN) is an ordered transfer too: the 1.5
        // store fields ride through with line_mask = 0.
        let mut clean = store_req(0x20C0, 64, 0, 4);
        clean.cbo_type = CBO_CLEAN;
        clean.use_bank_map = true;
        clean.bank_map = bank_map(&[(0, 0)]);
        clean.beat_data = [0xC0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        expect_store(&ctx, &h, 4, false, (0, false));
        let before = sh.pl2_store_req.borrow().len();
        send(&ctx, h.store_seqr.clone(), clean).await;
        let sh2 = sh.clone();
        wait_until(&ctx, "clean ordered beat", 100, move || sh2.pl2_store_req.borrow().len() > before).await;
        let fwd = sh.pl2_store_req.borrow()[before];
        check(&ctx, fwd.line_mask == 0 && fwd.cbo_type == CBO_CLEAN
                && fwd.use_bank_map && fwd.bank_map == clean.bank_map
                && fwd.beat_data == clean.beat_data && !fwd.excl,
            format!("ordered maintenance must carry store fields (1.10), got {fwd:?}"));
        send(&ctx, h.pl2_store_resp_seqr.clone(),
            L1DPL2StoreResp { idx: 4, is_frag1: false, fault: 0, exok: false }).await;
        wait_store_resp(&ctx, &h, 4).await;

        // Drain write form (1.10 first row): masked line, no ordered
        // fields -- excl/use_bank_map clear, beat/bank_map empty.
        expect_store(&ctx, &h, 5, false, (0, false));
        let before = sh.pl2_store_req.borrow().len();
        send(&ctx, h.store_seqr.clone(), store_req(0x2100, 4, 0x1234, 5)).await;
        wait_store_resp(&ctx, &h, 5).await;
        let sh2 = sh.clone();
        wait_until(&ctx, "drain beat", 100, move || sh2.pl2_store_req.borrow().len() > before).await;
        let drain = sh.pl2_store_req.borrow()[before];
        check(&ctx, drain.line_mask != 0 && !drain.excl && !drain.use_bank_map
                && drain.beat_data == DCACHE_BEAT_ZERO
                && drain.bank_map == DCACHE_BANK_MAP_EMPTY,
            format!("drain write must not carry ordered fields (1.10), got {drain:?}"));
        sh.op("spec_ordered_store_fields");
        ctx.wait_cycles(4).await;
    })
}

// ---------------------------------------------------------------- constrained-random ref model
// Sequential operations with settle windows; a stalled-drain burst
// every 20 ops exercises Sbuffer overlay against the model. The model
// is spec-derived: resident lines only from refill push, Sbuffer
// overlay ranks above resident/PL2 base, NC/excl bypass, drain writes
// apply masked bytes to PL2 memory and merge into a resident copy.
fn random_refmodel(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let sh = h.shared.clone();
        let mut rng = ctx.rng("l1d_random");
        let ops = ctx.knob_u64("ops", 120);
        let pool: [u64; 8] = [0x2000, 0x2040, 0x2080, 0x20C0, 0x2100, 0x2140, 0x2180, 0x21C0];
        let mut mem: HashMap<u64, CacheLineBytes> =
            pool.iter().map(|&la| (la, line_seed(la))).collect();
        let mut resident: HashMap<u64, CacheLineBytes> = HashMap::new();
        let mut sbuf: HashMap<u64, (CacheLineBytes, u64)> = HashMap::new();
        let mut drain_cursor = 0usize;
        let mut idx = 1000usize;
        let mut load_resps = 0usize;
        let mut store_resps = 0usize;
        let mut sizes = Randc::range(0, 3); // 1,2,4,8 via shift below

        // Apply newly observed drain writes to the model.
        macro_rules! apply_drains {
            () => {{
                let drains = sh.pl2_store_req.borrow().clone();
                while drain_cursor < drains.len() {
                    let d = drains[drain_cursor];
                    drain_cursor += 1;
                    if d.line_mask != 0 {
                        let la = d.phys_addr & !63;
                        let base = *mem.get(&la).unwrap_or(&CACHE_LINE_ZERO);
                        mem.insert(la, overlay(&base, &d.line_data, d.line_mask));
                        if let Some(r) = resident.get(&la).copied() {
                            resident.insert(la, overlay(&r, &d.line_data, d.line_mask));
                        }
                        if let Some((data, mask)) = sbuf.get(&la).copied() {
                            let rest = mask & !d.line_mask;
                            if rest == 0 {
                                sbuf.remove(&la);
                            } else {
                                sbuf.insert(la, (data, rest));
                            }
                        }
                    }
                }
            }};
        }
        macro_rules! settle {
            () => {{
                ctx.wait_cycles(8).await;
                apply_drains!();
            }};
        }

        ctx.wait_cycles(2).await;
        for op_i in 0..ops {
            idx += 1;
            let burst = op_i % 20 >= 17; // 3-op stalled-drain burst
            if op_i % 20 == 17 {
                settle!();
                h.pl2_store_sink.borrow_mut().stall = true;
            }
            if op_i % 20 == 0 && op_i > 0 {
                h.pl2_store_sink.borrow_mut().stall = false;
                settle!();
            }
            let la = *rng.pick(&pool);
            let choice = rng.dist(&[(34u64, 0u64), (30, 1), (10, 2), (8, 3), (8, 4), (10, 5)]);
            match choice {
                0 => {
                    // Cacheable scalar load.
                    let size = 1u8 << sizes.next(&mut rng);
                    let off = (rng.range_u64(0, 64 / size as u64 - 1) * size as u64) as usize;
                    let span = if size >= 64 { u64::MAX } else { ((1u64 << size) - 1) << off };
                    let (fd, fm) = sbuf.get(&la).copied().unwrap_or((CACHE_LINE_ZERO, 0));
                    let hit = resident.contains_key(&la);
                    let full = fm & span == span;
                    let base = resident.get(&la).copied().unwrap_or_else(|| mem[&la]);
                    let expected = extract(&overlay(&base, &fd, fm), off, size as usize);
                    expect_load(&ctx, &h, idx, false, (expected, 0, false, DCACHE_BEAT_ZERO));
                   
                    if hit {
                        sh.op("load_hit");
                    } else if full {
                        sh.op("load_sbuf_full");
                    } else if fm & span != 0 {
                        sh.op("load_sbuf_partial");
                    } else {
                        sh.op("load_miss");
                    }
                    let reqs_before = sh.pl2_load_req.borrow().len();
                    send(&ctx, h.load_seqr.clone(), load_req(la + off as u64, size, idx)).await;
                    if !hit && !full {
                        wait_pl2_load_req(&ctx, &h, reqs_before + 1).await;
                        let fwd = sh.pl2_load_req.borrow()[reqs_before];
                        check(&ctx, fwd.want_refill && fwd.phys_addr == la + off as u64,
                            "random miss must forward want_refill with original address".into());
                        send(&ctx, h.pl2_load_resp_seqr.clone(), L1DPL2LoadResp {
                            idx,
                            data: extract(&mem[&la], off, size as usize),
                            phys_addr: la + off as u64,
                            size,
                            cflow_hint: idx,
                            ..L1DPL2LoadResp::default()
                        }).await;
                    }
                    load_resps += 1;
                    wait_load_resp(&ctx, &h, load_resps).await;
                }
                1 => {
                    // Cacheable scalar store absorb/merge. In a burst the
                    // drain is stalled; otherwise settle drains it.
                    if !burst && sbuf.len() >= 4 && !sbuf.contains_key(&la) {
                        settle!();
                    }
                    let size = 1u8 << sizes.next(&mut rng);
                    let off = (rng.range_u64(0, 64 / size as u64 - 1) * size as u64) as usize;
                    let data = rng.next_u64();
                    let barrier = !burst && rng.bool_pct(15) && !sbuf.contains_key(&la);
                    let mut s = store_req(la + off as u64, size, data, idx);
                    s.barrier = barrier;
                    expect_store(&ctx, &h, idx, false, (0, false));
                   
                    if sbuf.contains_key(&la) {
                        sh.op("store_merge");
                    } else {
                        sh.op("store_absorb");
                    }
                    if barrier {
                        sh.op("store_barrier");
                    }
                    send(&ctx, h.store_seqr.clone(), s).await;
                    store_resps += 1;
                    wait_store_resp(&ctx, &h, store_resps).await;
                    let (mut line, mut mask) =
                        sbuf.get(&la).copied().unwrap_or((CACHE_LINE_ZERO, 0));
                    for i in 0..size as usize {
                        line[off + i] = (data >> (i * 8)) as u8;
                        mask |= 1u64 << (off + i);
                    }
                    sbuf.insert(la, (line, mask));
                    if !burst {
                        settle!();
                    }
                }
                2 => {
                    // Refill push installs the PL2 memory line.
                    if burst {
                        ctx.wait_cycles(2).await;
                        continue;
                    }
                    settle!();
                    let (fd, fm) = sbuf.get(&la).copied().unwrap_or((CACHE_LINE_ZERO, 0));
                    send(&ctx, h.refill_seqr.clone(),
                        PL2RefillPush { line_addr: la, line_data: mem[&la] }).await;
                    sh.op("refill");
                    ctx.wait_cycles(3).await;
                    resident.insert(la, overlay(&mem[&la], &fd, fm));
                }
                3 => {
                    // NC load bypass (sbuffer settled empty first).
                    if burst {
                        ctx.wait_cycles(2).await;
                        continue;
                    }
                    settle!();
                    let size = 1u8 << sizes.next(&mut rng);
                    let off = (rng.range_u64(0, 64 / size as u64 - 1) * size as u64) as usize;
                    let mut r = load_req(la + off as u64, size, idx);
                    r.memory_type = if rng.bool_pct(50) { MEM_TYPE_NC } else { MEM_TYPE_IO };
                    expect_load(&ctx, &h, idx, false,
                        (extract(&mem[&la], off, size as usize), 0, false, DCACHE_BEAT_ZERO));
                    sh.op(if r.memory_type == MEM_TYPE_NC { "load_nc" } else { "load_io" });
                   
                    let reqs_before = sh.pl2_load_req.borrow().len();
                    send(&ctx, h.load_seqr.clone(), r).await;
                    wait_pl2_load_req(&ctx, &h, reqs_before + 1).await;
                    check(&ctx, !sh.pl2_load_req.borrow()[reqs_before].want_refill,
                        "NC/IO random load must not want refill".into());
                    send(&ctx, h.pl2_load_resp_seqr.clone(), L1DPL2LoadResp {
                        idx,
                        data: extract(&mem[&la], off, size as usize),
                        phys_addr: la + off as u64,
                        size,
                        cflow_hint: idx,
                        ..L1DPL2LoadResp::default()
                    }).await;
                    load_resps += 1;
                    wait_load_resp(&ctx, &h, load_resps).await;
                }
                4 => {
                    // CacheCtrl maintenance.
                    if burst {
                        ctx.wait_cycles(2).await;
                        continue;
                    }
                    settle!();
                    let op = *rng.pick(&[CBO_INVAL, CBO_CLEAN, CBO_FLUSH]);
                    let tag = (idx & 0xFFFF) as u16;
                    let acks_before = sh.ack.borrow().len();
                    let evicts_before = sh.evict.borrow().len();
                    let was_resident = resident.contains_key(&la);
                    sh.op(match op {
                        CBO_INVAL => "cbo_inval",
                        CBO_CLEAN => "cbo_clean",
                        _ => "cbo_flush",
                    });
                    send(&ctx, h.ctrl_seqr.clone(),
                        CacheCtrlCmd { op, line_addr: la, tag }).await;
                    let sh2 = sh.clone();
                    wait_until(&ctx, "random ctrl ack", 200,
                        move || sh2.ack.borrow().len() > acks_before).await;
                    check(&ctx, sh.ack.borrow()[acks_before].tag == tag,
                        "random ctrl ack tag mismatch".into());
                    settle!();
                    match op {
                        CBO_INVAL => {
                            resident.remove(&la);
                            sbuf.remove(&la);
                        }
                        CBO_FLUSH => {
                            resident.remove(&la);
                        }
                        _ => {}
                    }
                    let evicted = sh.evict.borrow()[evicts_before..]
                        .iter().any(|e| e.line_addr == la);
                    check(&ctx, evicted == (was_resident && op != CBO_CLEAN),
                        format!("departure notice mismatch op {op} resident {was_resident}"));
                }
                _ => {
                    // Bank-mapped load (resident, sbuffer, or PL2 relay).
                    let bm = bank_map(&[(0, 0), (1, 1), (2, 2), (3, 3)]);
                    let (fd, fm) = sbuf.get(&la).copied().unwrap_or((CACHE_LINE_ZERO, 0));
                    let span: u64 = [0usize, 17, 34, 51].iter().map(|o| 1u64 << o).sum();
                    let hit = resident.contains_key(&la);
                    let full = fm & span == span;
                    let base = resident.get(&la).copied().unwrap_or_else(|| mem[&la]);
                    let fresh = overlay(&base, &fd, fm);
                    let mut r = load_req(la, 16, idx);
                    r.use_bank_map = true;
                    r.bank_map = bm;
                    expect_load(&ctx, &h, idx, false,
                        (extract(&fresh, 0, 16), 0, false, beat_of(&fresh, &bm)));
                    sh.op("load_bankmap");
                   
                    let reqs_before = sh.pl2_load_req.borrow().len();
                    send(&ctx, h.load_seqr.clone(), r).await;
                    if !hit && !full {
                        wait_pl2_load_req(&ctx, &h, reqs_before + 1).await;
                        send(&ctx, h.pl2_load_resp_seqr.clone(), L1DPL2LoadResp {
                            idx,
                            data: extract(&mem[&la], 0, 16),
                            phys_addr: la,
                            size: 16,
                            cflow_hint: idx,
                            beat_data: beat_of(&mem[&la], &bm),
                            bank_map: bm,
                            use_bank_map: true,
                            ..L1DPL2LoadResp::default()
                        }).await;
                    }
                    load_resps += 1;
                    wait_load_resp(&ctx, &h, load_resps).await;
                }
            }
        }
        h.pl2_store_sink.borrow_mut().stall = false;
        settle!();
        check(&ctx, sbuf.is_empty(), "model sbuffer must drain at end of random run".into());
        check(&ctx, h.sbuf_empty.call(()), "DUT sbuffer must be empty at end of random run".into());
    })
}


// ---------------------------------------------------------------- V1 fault / class matrix
// Deterministic outcome sequence per access (local, pl2, fault, fault,
// pl2, local, fault, local, local, pl2, pl2) so every outcome
// transition bin and every access x memclass x outcome combination
// (except the structurally impossible NC/IO-local) is hit in one run,
// including IO store, NC/IO load fault, maintenance fault, and
// exclusive bank-mapped load/store (orthogonal excl x bankmap axes).
fn fault_matrix(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let sh = h.shared.clone();
        ctx.wait_cycles(2).await;
        send(&ctx, h.refill_seqr.clone(), PL2RefillPush { line_addr: 0x2000, line_data: line_seed(0x2000) }).await;
        ctx.wait_cycles(3).await;
        let mut lr = 0usize;
        // L1 local hit.
        expect_load(&ctx, &h, 1, false, (extract(&line_seed(0x2000), 0, 4), 0, false, DCACHE_BEAT_ZERO));
        send(&ctx, h.load_seqr.clone(), load_req(0x2000, 4, 1)).await;
        lr += 1; wait_load_resp(&ctx, &h, lr).await;
        // L2 cacheable miss, PL2 ok.
        expect_load(&ctx, &h, 2, false, (extract(&line_seed(0x2100), 0, 4), 0, false, DCACHE_BEAT_ZERO));
        let before = sh.pl2_load_req.borrow().len();
        send(&ctx, h.load_seqr.clone(), load_req(0x2100, 4, 2)).await;
        wait_pl2_load_req(&ctx, &h, before + 1).await;
        send(&ctx, h.pl2_load_resp_seqr.clone(), L1DPL2LoadResp {
            idx: 2, data: extract(&line_seed(0x2100), 0, 4), phys_addr: 0x2100, size: 4,
            cflow_hint: 2, ..L1DPL2LoadResp::default()
        }).await;
        lr += 1; wait_load_resp(&ctx, &h, lr).await;
        // L3 NC fault, L4 IO fault: fault supplies no usable data (1.6).
        for (idx, mem, fault) in [(3usize, MEM_TYPE_NC, 7u16), (4, MEM_TYPE_IO, 8)] {
            let mut r = load_req(0x3000, 4, idx);
            r.memory_type = mem;
            expect_load(&ctx, &h, idx, false, (0, fault, false, DCACHE_BEAT_ZERO));
            let before = sh.pl2_load_req.borrow().len();
            send(&ctx, h.load_seqr.clone(), r).await;
            wait_pl2_load_req(&ctx, &h, before + 1).await;
            send(&ctx, h.pl2_load_resp_seqr.clone(), L1DPL2LoadResp {
                idx, data: 0xDEAD, fault, phys_addr: 0x3000, size: 4,
                cflow_hint: idx, ..L1DPL2LoadResp::default()
            }).await;
            lr += 1; wait_load_resp(&ctx, &h, lr).await;
        }
        // L5 NC ok.
        let mut r = load_req(0x3004, 4, 5);
        r.memory_type = MEM_TYPE_NC;
        expect_load(&ctx, &h, 5, false, (0xCAFE, 0, false, DCACHE_BEAT_ZERO));
        let before = sh.pl2_load_req.borrow().len();
        send(&ctx, h.load_seqr.clone(), r).await;
        wait_pl2_load_req(&ctx, &h, before + 1).await;
        send(&ctx, h.pl2_load_resp_seqr.clone(), L1DPL2LoadResp {
            idx: 5, data: 0xCAFE, phys_addr: 0x3004, size: 4, cflow_hint: 5,
            ..L1DPL2LoadResp::default()
        }).await;
        lr += 1; wait_load_resp(&ctx, &h, lr).await;
        // L6 local hit, L7 cacheable miss fault, L8/L9 local hits.
        expect_load(&ctx, &h, 6, false, (extract(&line_seed(0x2000), 4, 4), 0, false, DCACHE_BEAT_ZERO));
        send(&ctx, h.load_seqr.clone(), load_req(0x2004, 4, 6)).await;
        lr += 1; wait_load_resp(&ctx, &h, lr).await;
        expect_load(&ctx, &h, 7, false, (0, 9, false, DCACHE_BEAT_ZERO));
        let before = sh.pl2_load_req.borrow().len();
        send(&ctx, h.load_seqr.clone(), load_req(0x2200, 4, 7)).await;
        wait_pl2_load_req(&ctx, &h, before + 1).await;
        send(&ctx, h.pl2_load_resp_seqr.clone(), L1DPL2LoadResp {
            idx: 7, data: 0xBEEF, fault: 9, phys_addr: 0x2200, size: 4,
            cflow_hint: 7, ..L1DPL2LoadResp::default()
        }).await;
        lr += 1; wait_load_resp(&ctx, &h, lr).await;
        for (idx, off) in [(8usize, 8u64), (9, 12)] {
            expect_load(&ctx, &h, idx, false,
                (extract(&line_seed(0x2000), off as usize, 4), 0, false, DCACHE_BEAT_ZERO));
            send(&ctx, h.load_seqr.clone(), load_req(0x2000 + off, 4, idx)).await;
            lr += 1; wait_load_resp(&ctx, &h, lr).await;
        }
        // L10 IO ok, L11 exclusive bank-mapped ok (excl x mapped axis;
        // the forwarded beat must retain excl and the bank map, 1.8).
        let mut r = load_req(0x3008, 4, 10);
        r.memory_type = MEM_TYPE_IO;
        expect_load(&ctx, &h, 10, false, (0xF00D, 0, false, DCACHE_BEAT_ZERO));
        let before = sh.pl2_load_req.borrow().len();
        send(&ctx, h.load_seqr.clone(), r).await;
        wait_pl2_load_req(&ctx, &h, before + 1).await;
        send(&ctx, h.pl2_load_resp_seqr.clone(), L1DPL2LoadResp {
            idx: 10, data: 0xF00D, phys_addr: 0x3008, size: 4, cflow_hint: 10,
            ..L1DPL2LoadResp::default()
        }).await;
        lr += 1; wait_load_resp(&ctx, &h, lr).await;
        let bm = bank_map(&[(0, 0), (1, 1), (2, 2)]);
        let mut r = load_req(0x2000, 16, 11);
        r.excl = true;
        r.use_bank_map = true;
        r.bank_map = bm;
        let mut beat = DCACHE_BEAT_ZERO;
        beat[0] = 0xA0; beat[1] = 0xA1; beat[2] = 0xA2;
        expect_load(&ctx, &h, 11, false, (0xA0, 0, true, beat));
        let before = sh.pl2_load_req.borrow().len();
        send(&ctx, h.load_seqr.clone(), r).await;
        wait_pl2_load_req(&ctx, &h, before + 1).await;
        {
            let fwd = sh.pl2_load_req.borrow()[before];
            check(&ctx, fwd.excl && fwd.use_bank_map && fwd.bank_map == bm && !fwd.want_refill,
                "exclusive mapped load must forward excl + bank_map, want_refill=0 (1.8)".into());
        }
        send(&ctx, h.pl2_load_resp_seqr.clone(), L1DPL2LoadResp {
            idx: 11, data: 0xA0, phys_addr: 0x2000, size: 16, cflow_hint: 11,
            beat_data: beat, bank_map: bm, use_bank_map: true, exok: true,
            ..L1DPL2LoadResp::default()
        }).await;
        lr += 1; wait_load_resp(&ctx, &h, lr).await;

        // Stores: same outcome sequence.
        let mut sr = 0usize;
        macro_rules! absorb {
            ($idx:expr, $addr:expr) => {{
                expect_store(&ctx, &h, $idx, false, (0, false));
                send(&ctx, h.store_seqr.clone(), store_req($addr, 4, 0x5A5A, $idx)).await;
                sr += 1; wait_store_resp(&ctx, &h, sr).await;
                ctx.wait_cycles(8).await; // drain before any ordered store
            }};
        }
        macro_rules! ordered {
            ($req:expr, $idx:expr, $fault:expr) => {{
                expect_store(&ctx, &h, $idx, false, ($fault, false));
                let before = sh.pl2_store_req.borrow().len();
                send(&ctx, h.store_seqr.clone(), $req).await;
                let sh2 = sh.clone();
                wait_until(&ctx, "ordered store beat", 200,
                    move || sh2.pl2_store_req.borrow()[before..].iter().any(|b| b.line_mask == 0 && b.idx == $idx)).await;
                send(&ctx, h.pl2_store_resp_seqr.clone(),
                    L1DPL2StoreResp { idx: $idx, is_frag1: false, fault: $fault, exok: false }).await;
                sr += 1; wait_store_resp(&ctx, &h, sr).await;
            }};
        }
        absorb!(21, 0x2300); // local
        let mut s = store_req(0x3000, 4, 0x11, 22); s.memory_type = MEM_TYPE_NC;
        ordered!(s, 22, 0); // pl2
        let mut s = store_req(0x3004, 4, 0x22, 23); s.memory_type = MEM_TYPE_NC;
        ordered!(s, 23, 11); // fault
        let mut s = store_req(0x3008, 4, 0x33, 24); s.memory_type = MEM_TYPE_IO;
        ordered!(s, 24, 12); // fault
        let mut s = store_req(0x300C, 4, 0x44, 25); s.memory_type = MEM_TYPE_IO;
        ordered!(s, 25, 0); // pl2
        absorb!(26, 0x2340); // local
        let mut s = store_req(0x2000, 64, 0, 27); s.cbo_type = CBO_CLEAN;
        ordered!(s, 27, 13); // cacheable maintenance fault
        absorb!(28, 0x2380); // local
        absorb!(29, 0x23C0); // local
        let mut s = store_req(0x2000, 4, 0x55, 30); s.excl = true;
        ordered!(s, 30, 0); // pl2
        let mut s = store_req(0x2000, 16, 0, 31);
        s.excl = true; s.use_bank_map = true; s.bank_map = bm;
        s.beat_data = beat;
        ordered!(s, 31, 0); // pl2, excl x mapped axis
        ctx.wait_cycles(8).await;
        check(&ctx, sh.load_resp.borrow().len() == lr && sh.store_resp.borrow().len() == sr,
            "fault matrix exactly-once response counts".into());
    })
}

// ---------------------------------------------------------------- V2 random breadth
// Evicting pool (24 lines, 6 per set vs 2 ways), unaligned sizes
// 1..=8 at arbitrary in-line offsets, excl/NC/IO/ZERO/probe/bank-map
// in the mix, PL2 fault injection, concurrent bursts, and sink
// stalls on every output. The model tracks residency exactly via
// observed evict notices, so eviction is modeled, not assumed away.
fn random_breadth(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let sh = h.shared.clone();
        let mut rng = ctx.rng("l1d_breadth");
        let ops = ctx.knob_u64("breadth_ops", 160);
        let pool: Vec<u64> = (0..24).map(|i| 0x2000 + i * 0x40).collect();
        let mut mem: HashMap<u64, CacheLineBytes> =
            pool.iter().map(|&la| (la, line_seed(la))).collect();
        let mut resident: HashMap<u64, CacheLineBytes> = HashMap::new();
        let mut sbuf: HashMap<u64, (CacheLineBytes, u64)> = HashMap::new();
        let mut drain_cursor = 0usize;
        let mut evict_cursor = 0usize;
        let mut idx = 5000usize;
        let mut load_resps = 0usize;
        let mut store_resps = 0usize;
        let mut probe_resps = 0usize;
        let mut acks = 0usize;
        let mut tag = 100u16;
        // Fault injection is counter-guaranteed (every 3rd bypass
        // load / ordered store), not left to seed luck.
        let mut bypass_loads = 0usize;
        let mut ordered_stores = 0usize;

        macro_rules! apply_observed {
            () => {{
                let drains = sh.pl2_store_req.borrow().clone();
                while drain_cursor < drains.len() {
                    let d = drains[drain_cursor];
                    drain_cursor += 1;
                    if d.line_mask != 0 {
                        let la = d.phys_addr & !63;
                        let base = *mem.get(&la).unwrap_or(&CACHE_LINE_ZERO);
                        mem.insert(la, overlay(&base, &d.line_data, d.line_mask));
                        if let Some(r) = resident.get(&la).copied() {
                            resident.insert(la, overlay(&r, &d.line_data, d.line_mask));
                        }
                        if let Some((data, mask)) = sbuf.get(&la).copied() {
                            let rest = mask & !d.line_mask;
                            if rest == 0 { sbuf.remove(&la); } else { sbuf.insert(la, (data, rest)); }
                        }
                    }
                }
                let evicts = sh.evict.borrow().clone();
                while evict_cursor < evicts.len() {
                    resident.remove(&evicts[evict_cursor].line_addr);
                    evict_cursor += 1;
                }
            }};
        }
        macro_rules! settle {
            () => {{
                h.pl2_store_sink.borrow_mut().stall = false;
                ctx.wait_cycles(10).await;
                apply_observed!();
            }};
        }
        // Issue one load and reactively service its PL2 request if one
        // appears (hit / full Sbuffer coverage needs none). $resp is
        // the PL2 response to return when forwarded.
        macro_rules! do_load {
            ($req:expr, $resp:expr) => {{
                let before = sh.pl2_load_req.borrow().len();
                let want = load_resps + 1;
                let done = send_async(&ctx, h.load_seqr.clone(), $req);
                let mut serviced = false;
                for _ in 0..300 {
                    if !serviced && sh.pl2_load_req.borrow().len() > before {
                        send(&ctx, h.pl2_load_resp_seqr.clone(), $resp).await;
                        serviced = true;
                    }
                    if sh.load_resp.borrow().len() >= want { break; }
                    ctx.next_cycle().await;
                }
                check(&ctx, sh.load_resp.borrow().len() >= want, "breadth load response timeout".into());
                while !done.get() { ctx.next_cycle().await; }
                load_resps += 1;
            }};
        }
        macro_rules! do_ordered_store {
            ($req:expr, $idx:expr, $fault:expr) => {{
                let before = sh.pl2_store_req.borrow().len();
                send(&ctx, h.store_seqr.clone(), $req).await;
                let sh2 = sh.clone();
                wait_until(&ctx, "breadth ordered beat", 300, move || {
                    sh2.pl2_store_req.borrow()[before..].iter().any(|b| b.line_mask == 0 && b.idx == $idx)
                }).await;
                send(&ctx, h.pl2_store_resp_seqr.clone(),
                    L1DPL2StoreResp { idx: $idx, is_frag1: false, fault: $fault, exok: false }).await;
                store_resps += 1;
                wait_store_resp(&ctx, &h, store_resps).await;
            }};
        }

        ctx.wait_cycles(2).await;
        for op_i in 0..ops {
            idx += 1;
            // Concurrent burst: 4 loads + 2 stores to distinct lines,
            // drain stalled, PL2 requests serviced reactively.
            if op_i % 25 == 24 {
                settle!();
                h.pl2_store_sink.borrow_mut().stall = true;
                let mut lines: Vec<u64> = Vec::new();
                while lines.len() < 6 {
                    let la = *rng.pick(&pool);
                    if !lines.contains(&la) { lines.push(la); }
                }
                let mut dones = Vec::new();
                let mut pending_pl2: Vec<(usize, u64)> = Vec::new(); // idx, line
                for (k, &la) in lines.iter().enumerate() {
                    idx += 1;
                    if k < 4 {
                        let (fd, fm) = sbuf.get(&la).copied().unwrap_or((CACHE_LINE_ZERO, 0));
                        let base = resident.get(&la).copied().unwrap_or(mem[&la]);
                        let expected = extract(&overlay(&base, &fd, fm), 0, 8);
                        expect_load(&ctx, &h, idx, false, (expected, 0, false, DCACHE_BEAT_ZERO));
                        dones.push(send_async(&ctx, h.load_seqr.clone(), load_req(la, 8, idx)));
                        pending_pl2.push((idx, la));
                    } else {
                        expect_store(&ctx, &h, idx, false, (0, false));
                        let data = rng.next_u64();
                        dones.push(send_async(&ctx, h.store_seqr.clone(), store_req(la, 8, data, idx)));
                        let (mut line, mut mask) = sbuf.get(&la).copied().unwrap_or((CACHE_LINE_ZERO, 0));
                        for i in 0..8 { line[i] = (data >> (i * 8)) as u8; mask |= 1u64 << i; }
                        sbuf.insert(la, (line, mask));
                    }
                }
                let reqs_before = sh.pl2_load_req.borrow().len();
                let mut serviced: Vec<usize> = Vec::new();
                for _ in 0..400 {
                    let reqs = sh.pl2_load_req.borrow().clone();
                    for r in &reqs[reqs_before..] {
                        if !serviced.contains(&r.idx) {
                            if let Some(&(_, la)) = pending_pl2.iter().find(|(i, _)| *i == r.idx) {
                                send(&ctx, h.pl2_load_resp_seqr.clone(), L1DPL2LoadResp {
                                    idx: r.idx, data: extract(&mem[&la], 0, 8), phys_addr: la,
                                    size: 8, cflow_hint: r.idx, ..L1DPL2LoadResp::default()
                                }).await;
                                serviced.push(r.idx);
                            }
                        }
                    }
                    if sh.load_resp.borrow().len() >= load_resps + 4
                        && sh.store_resp.borrow().len() >= store_resps + 2 { break; }
                    ctx.next_cycle().await;
                }
                load_resps += 4;
                store_resps += 2;
                check(&ctx, sh.load_resp.borrow().len() >= load_resps
                    && sh.store_resp.borrow().len() >= store_resps,
                    "concurrent burst responses missing".into());
                for d in &dones { while !d.get() { ctx.next_cycle().await; } }
                settle!();
                continue;
            }

            let la = *rng.pick(&pool);
            let choice = rng.dist(&[(26u64, 0u64), (22, 1), (10, 2), (12, 3), (8, 4), (6, 5), (6, 6), (5, 7), (5, 8)]);
            match choice {
                0 => {
                    // Cacheable load, unaligned size/offset in-line.
                    let size = 1 + rng.range_u64(0, 7) as u8;
                    let off = rng.range_u64(0, 64 - size as u64) as usize;
                    let (fd, fm) = sbuf.get(&la).copied().unwrap_or((CACHE_LINE_ZERO, 0));
                    let base = resident.get(&la).copied().unwrap_or(mem[&la]);
                    let expected = extract(&overlay(&base, &fd, fm), off, size as usize);
                    let fault = if !resident.contains_key(&la) && rng.bool_pct(12) { 21 } else { 0 };
                    if fault != 0 {
                        expect_load(&ctx, &h, idx, false, (0, fault, false, DCACHE_BEAT_ZERO));
                    } else {
                        expect_load(&ctx, &h, idx, false, (expected, 0, false, DCACHE_BEAT_ZERO));
                    }
                    do_load!(load_req(la + off as u64, size, idx), L1DPL2LoadResp {
                        idx, data: extract(&mem[&la], off, size as usize), fault,
                        phys_addr: la + off as u64, size, cflow_hint: idx,
                        ..L1DPL2LoadResp::default()
                    });
                }
                1 => {
                    // Cacheable store absorb/merge, unaligned; ZERO
                    // span sometimes (partial and full-block).
                    if sbuf.len() >= 4 && !sbuf.contains_key(&la) { settle!(); }
                    let zero = rng.bool_pct(20);
                    let full = zero && rng.bool_pct(40);
                    let size: u8 = if full { 64 } else { 1 + rng.range_u64(0, 7) as u8 };
                    let off = if full { 0 } else { rng.range_u64(0, 64 - size as u64) as usize };
                    let data = rng.next_u64();
                    let mut s = store_req(la + off as u64, size, data, idx);
                    if zero { s.cbo_type = CBO_ZERO; sh.op("store_zero"); }
                    expect_store(&ctx, &h, idx, false, (0, false));
                    send(&ctx, h.store_seqr.clone(), s).await;
                    store_resps += 1;
                    wait_store_resp(&ctx, &h, store_resps).await;
                    let (mut line, mut mask) = sbuf.get(&la).copied().unwrap_or((CACHE_LINE_ZERO, 0));
                    for i in 0..size as usize {
                        line[off + i] = if zero { 0 } else { (data >> (i * 8)) as u8 };
                        mask |= 1u64 << (off + i);
                    }
                    sbuf.insert(la, (line, mask));
                    if rng.bool_pct(60) { settle!(); }
                }
                2 => {
                    // Refill push; may evict (observed via evict log).
                    settle!();
                    let (fd, fm) = sbuf.get(&la).copied().unwrap_or((CACHE_LINE_ZERO, 0));
                    send(&ctx, h.refill_seqr.clone(),
                        PL2RefillPush { line_addr: la, line_data: mem[&la] }).await;
                    sh.op("refill");
                    ctx.wait_cycles(4).await;
                    apply_observed!();
                    resident.insert(la, overlay(&mem[&la], &fd, fm));
                }
                3 => {
                    // NC/IO/excl load bypass with fault injection.
                    let size = 1 + rng.range_u64(0, 7) as u8;
                    let off = rng.range_u64(0, 64 - size as u64) as usize;
                    let mut r = load_req(la + off as u64, size, idx);
                    let excl = rng.bool_pct(33);
                    r.excl = excl;
                    r.memory_type = if rng.bool_pct(50) { MEM_TYPE_NC } else { MEM_TYPE_IO };
                    bypass_loads += 1;
                    let fault = if bypass_loads % 3 == 0 || rng.bool_pct(10) { 22 } else { 0 };
                    let exok = excl && fault == 0 && rng.bool_pct(70);
                    if fault != 0 {
                        expect_load(&ctx, &h, idx, false, (0, fault, false, DCACHE_BEAT_ZERO));
                    } else {
                        expect_load(&ctx, &h, idx, false,
                            (extract(&mem[&la], off, size as usize), 0, exok, DCACHE_BEAT_ZERO));
                    }
                    sh.op(if excl { "load_excl" } else if r.memory_type == MEM_TYPE_NC { "load_nc" } else { "load_io" });
                    do_load!(r, L1DPL2LoadResp {
                        idx, data: extract(&mem[&la], off, size as usize), fault, exok,
                        phys_addr: la + off as u64, size, cflow_hint: idx,
                        ..L1DPL2LoadResp::default()
                    });
                }
                4 => {
                    // NC/IO/excl/ZERO ordered store; only on lines with
                    // no resident copy or Sbuffer entry (a bypass write
                    // to a resident line is incoherent usage).
                    settle!();
                    if resident.contains_key(&la) || sbuf.contains_key(&la) { continue; }
                    let size = 1 + rng.range_u64(0, 7) as u8;
                    let off = rng.range_u64(0, 64 - size as u64) as usize;
                    let data = rng.next_u64();
                    let mut s = store_req(la + off as u64, size, data, idx);
                    let kind = rng.range_u64(0, 3);
                    match kind {
                        0 => { s.memory_type = MEM_TYPE_NC; sh.op("store_nc"); }
                        1 => { s.memory_type = MEM_TYPE_IO; }
                        2 => { s.excl = true; sh.op("store_excl"); }
                        _ => { s.memory_type = MEM_TYPE_NC; s.cbo_type = CBO_ZERO; sh.op("store_zero"); }
                    }
                    ordered_stores += 1;
                    let fault = if ordered_stores % 3 == 0 || rng.bool_pct(10) { 23 } else { 0 };
                    expect_store(&ctx, &h, idx, false, (fault, false));
                    let before = sh.pl2_store_req.borrow().len();
                    do_ordered_store!(s, idx, fault);
                    if kind == 3 {
                        let beat = sh.pl2_store_req.borrow()[before..].iter()
                            .find(|b| b.line_mask == 0 && b.idx == idx).copied();
                        check(&ctx, beat.map(|b| b.data == 0).unwrap_or(false),
                            "uncached ZERO must carry explicit zero data (3.6)".into());
                    }
                    if fault == 0 {
                        let mut line = mem[&la];
                        for i in 0..size as usize {
                            line[off + i] = if kind == 3 { 0 } else { (data >> (i * 8)) as u8 };
                        }
                        mem.insert(la, line);
                    }
                }
                5 => {
                    // CacheCtrl maintenance with ack-sink stall.
                    settle!();
                    let op = *rng.pick(&[CBO_INVAL, CBO_CLEAN, CBO_FLUSH]);
                    tag += 1;
                    let was_resident = resident.contains_key(&la);
                    let evicts_before = sh.evict.borrow().len();
                    h.ack_sink.borrow_mut().stall = true;
                    let acks_before = sh.ack.borrow().len();
                    send(&ctx, h.ctrl_seqr.clone(), CacheCtrlCmd { op, line_addr: la, tag }).await;
                    ctx.wait_cycles(5).await;
                    check(&ctx, sh.ack.borrow().len() == acks_before,
                        "stalled ack sink must see no ack transfer".into());
                    h.ack_sink.borrow_mut().stall = false;
                    let sh2 = sh.clone();
                    wait_until(&ctx, "breadth ctrl ack", 200,
                        move || sh2.ack.borrow().len() > acks_before).await;
                    acks += 1;
                    check(&ctx, sh.ack.borrow()[acks_before].tag == tag, "breadth ack tag".into());
                    settle!();
                    match op {
                        CBO_INVAL => { resident.remove(&la); sbuf.remove(&la); }
                        CBO_FLUSH => { resident.remove(&la); }
                        _ => {}
                    }
                    let departed = sh.evict.borrow()[evicts_before..].iter().any(|e| e.line_addr == la);
                    check(&ctx, departed == (was_resident && op != CBO_CLEAN),
                        format!("breadth departure mismatch op {op} resident {was_resident}"));
                }
                6 => {
                    // VA probe hit/miss/cancel (no Sbuffer line: hit
                    // semantics there are the spec_probe scenario).
                    if sbuf.contains_key(&la) { continue; }
                    tag += 1;
                    let ptag = tag as usize;
                    if rng.bool_pct(25) {
                        sh.probe_board.borrow_mut().write_expected(&ctx, ptag, (false, 0));
                        sh.op("probe_cancel");
                        send(&ctx, h.probe_req_seqr.clone(),
                            VAProbeReq { tag: ptag, vaddr: la, memory_type: 0 }).await;
                        ctx.wait_cycles(2).await;
                        send(&ctx, h.probe_cancel_seqr.clone(), VAProbeCancel { tag: ptag }).await;
                    } else {
                        let hit = resident.contains_key(&la);
                        let data = if hit { extract(&resident[&la], 0, 8) } else { 0 };
                        sh.probe_board.borrow_mut().write_expected(&ctx, ptag, (hit, data));
                        sh.op(if hit { "probe_hit" } else { "probe_miss" });
                        send(&ctx, h.probe_req_seqr.clone(),
                            VAProbeReq { tag: ptag, vaddr: la, memory_type: 0 }).await;
                        ctx.wait_cycles(2).await;
                        send(&ctx, h.probe_pa_seqr.clone(),
                            VAProbePA { tag: ptag, paddr: la, memory_type: MEM_TYPE_CACHEABLE }).await;
                    }
                    probe_resps += 1;
                    let sh2 = sh.clone();
                    let want = probe_resps;
                    wait_until(&ctx, "breadth probe resp", 200,
                        move || sh2.probe_resp.borrow().len() >= want).await;
                }
                7 => {
                    // Bank-mapped load with random lane selection.
                    let mut spec: Vec<(usize, u8)> = Vec::new();
                    for n in 0..6usize {
                        if rng.bool_pct(60) { spec.push((n, rng.range_u64(0, 3) as u8)); }
                    }
                    if spec.is_empty() { spec.push((0, 0)); }
                    let bm = bank_map(&spec);
                    let (fd, fm) = sbuf.get(&la).copied().unwrap_or((CACHE_LINE_ZERO, 0));
                    let base = resident.get(&la).copied().unwrap_or(mem[&la]);
                    let fresh = overlay(&base, &fd, fm);
                    let mut r = load_req(la, 16, idx);
                    r.use_bank_map = true;
                    r.bank_map = bm;
                    expect_load(&ctx, &h, idx, false,
                        (extract(&fresh, 0, 16), 0, false, beat_of(&fresh, &bm)));
                    sh.op("load_bankmap");
                    do_load!(r, L1DPL2LoadResp {
                        idx, data: extract(&mem[&la], 0, 16), phys_addr: la, size: 16,
                        cflow_hint: idx, beat_data: beat_of(&mem[&la], &bm),
                        bank_map: bm, use_bank_map: true, ..L1DPL2LoadResp::default()
                    });
                }
                _ => {
                    // Sink-stall rotation: load resp / store resp /
                    // PL2 load req / probe resp / evict sinks.
                    settle!();
                    match rng.range_u64(0, 4) {
                        0 => {
                            send(&ctx, h.refill_seqr.clone(),
                                PL2RefillPush { line_addr: la, line_data: mem[&la] }).await;
                            ctx.wait_cycles(4).await;
                            apply_observed!();
                            resident.insert(la, mem[&la]);
                            h.load_resp_sink.borrow_mut().stall = true;
                            expect_load(&ctx, &h, idx, false,
                                (extract(&mem[&la], 0, 4), 0, false, DCACHE_BEAT_ZERO));
                            let before = sh.load_resp.borrow().len();
                            send(&ctx, h.load_seqr.clone(), load_req(la, 4, idx)).await;
                            ctx.wait_cycles(6).await;
                            check(&ctx, sh.load_resp.borrow().len() == before,
                                "stalled load resp sink must see no transfer".into());
                            h.load_resp_sink.borrow_mut().stall = false;
                            load_resps += 1;
                            wait_load_resp(&ctx, &h, load_resps).await;
                        }
                        1 => {
                            h.store_resp_sink.borrow_mut().stall = true;
                            expect_store(&ctx, &h, idx, false, (0, false));
                            let before = sh.store_resp.borrow().len();
                            send(&ctx, h.store_seqr.clone(), store_req(la, 4, 0x77, idx)).await;
                            ctx.wait_cycles(6).await;
                            check(&ctx, sh.store_resp.borrow().len() == before,
                                "stalled store resp sink must see no transfer".into());
                            h.store_resp_sink.borrow_mut().stall = false;
                            store_resps += 1;
                            wait_store_resp(&ctx, &h, store_resps).await;
                            let (mut line, mut mask) = sbuf.get(&la).copied().unwrap_or((CACHE_LINE_ZERO, 0));
                            for i in 0..4 { line[i] = (0x77u64 >> (i * 8)) as u8; mask |= 1u64 << i; }
                            sbuf.insert(la, (line, mask));
                            settle!();
                        }
                        2 => {
                            // PL2 load-req sink stall on a miss: the
                            // request is held, then delivered once.
                            let miss_la = *pool.iter().find(|&&l| !resident.contains_key(&l)).unwrap_or(&la);
                            h.pl2_load_sink.borrow_mut().stall = true;
                            expect_load(&ctx, &h, idx, false,
                                (extract(&mem[&miss_la], 0, 4), 0, false, DCACHE_BEAT_ZERO));
                            let before = sh.pl2_load_req.borrow().len();
                            send(&ctx, h.load_seqr.clone(), load_req(miss_la, 4, idx)).await;
                            ctx.wait_cycles(6).await;
                            check(&ctx, sh.pl2_load_req.borrow().len() == before,
                                "stalled PL2 load sink must see no request".into());
                            h.pl2_load_sink.borrow_mut().stall = false;
                            wait_pl2_load_req(&ctx, &h, before + 1).await;
                            send(&ctx, h.pl2_load_resp_seqr.clone(), L1DPL2LoadResp {
                                idx, data: extract(&mem[&miss_la], 0, 4), phys_addr: miss_la,
                                size: 4, cflow_hint: idx, ..L1DPL2LoadResp::default()
                            }).await;
                            load_resps += 1;
                            wait_load_resp(&ctx, &h, load_resps).await;
                        }
                        3 => {
                            h.probe_resp_sink.borrow_mut().stall = true;
                            tag += 1;
                            let ptag = tag as usize;
                            let hit = resident.contains_key(&la) && !sbuf.contains_key(&la);
                            let data = if hit { extract(&resident[&la], 0, 8) } else { 0 };
                            sh.probe_board.borrow_mut().write_expected(&ctx, ptag, (hit, data));
                            let before = sh.probe_resp.borrow().len();
                            send(&ctx, h.probe_req_seqr.clone(),
                                VAProbeReq { tag: ptag, vaddr: la, memory_type: 0 }).await;
                            ctx.wait_cycles(2).await;
                            send(&ctx, h.probe_pa_seqr.clone(),
                                VAProbePA { tag: ptag, paddr: la, memory_type: MEM_TYPE_CACHEABLE }).await;
                            ctx.wait_cycles(6).await;
                            check(&ctx, sh.probe_resp.borrow().len() == before,
                                "stalled probe resp sink must see no transfer".into());
                            h.probe_resp_sink.borrow_mut().stall = false;
                            probe_resps += 1;
                            let sh2 = sh.clone();
                            let want = probe_resps;
                            wait_until(&ctx, "breadth probe resp after stall", 200,
                                move || sh2.probe_resp.borrow().len() >= want).await;
                        }
                        _ => {
                            // Evict sink stall across a flush departure.
                            send(&ctx, h.refill_seqr.clone(),
                                PL2RefillPush { line_addr: la, line_data: mem[&la] }).await;
                            ctx.wait_cycles(4).await;
                            apply_observed!();
                            resident.insert(la, mem[&la]);
                            h.evict_sink.borrow_mut().stall = true;
                            tag += 1;
                            let acks_before = sh.ack.borrow().len();
                            let evicts_before = sh.evict.borrow().len();
                            send(&ctx, h.ctrl_seqr.clone(),
                                CacheCtrlCmd { op: CBO_FLUSH, line_addr: la, tag }).await;
                            let sh2 = sh.clone();
                            wait_until(&ctx, "breadth flush ack", 200,
                                move || sh2.ack.borrow().len() > acks_before).await;
                            acks += 1;
                            ctx.wait_cycles(4).await;
                            check(&ctx, sh.evict.borrow().len() == evicts_before,
                                "stalled evict sink must see no departure".into());
                            h.evict_sink.borrow_mut().stall = false;
                            let sh2 = sh.clone();
                            wait_until(&ctx, "breadth departure after stall", 200,
                                move || sh2.evict.borrow().len() > evicts_before).await;
                            resident.remove(&la);
                            settle!();
                        }
                    }
                }
            }
        }
        settle!();
        // Breadth witnesses: the pool really evicted and faults were
        // really injected in this seed (not just reachable in theory).
        check(&ctx, !sh.evict.borrow().is_empty(),
            "breadth pool must evict (24 lines vs 8-line capacity)".into());
        check(&ctx, sh.load_resp.borrow().iter().any(|r| r.fault != 0)
            && sh.store_resp.borrow().iter().any(|r| r.fault != 0),
            "breadth must inject load and store faults".into());
        check(&ctx, sbuf.is_empty(), "breadth model sbuffer must drain at end".into());
        check(&ctx, h.sbuf_empty.call(()), "breadth DUT sbuffer must be empty at end".into());
        // Exactly-once totals, stable across idle cycles (V3).
        let totals = (sh.load_resp.borrow().len(), sh.store_resp.borrow().len(),
                      sh.probe_resp.borrow().len(), sh.ack.borrow().len(), sh.evict.borrow().len());
        check(&ctx, totals.0 == load_resps && totals.1 == store_resps
            && totals.2 == probe_resps && totals.3 == acks,
            format!("breadth exactly-once totals {totals:?} vs ({load_resps},{store_resps},{probe_resps},{acks})"));
        ctx.wait_cycles(12).await;
        let totals2 = (sh.load_resp.borrow().len(), sh.store_resp.borrow().len(),
                       sh.probe_resp.borrow().len(), sh.ack.borrow().len(), sh.evict.borrow().len());
        check(&ctx, totals == totals2, "no spurious transfers after quiescence".into());
    })
}

// ---------------------------------------------------------------- V3 stall stability / exactly-once
// Blocked outputs retain identity and payload (spec 0.3/3.8): queued
// responses under sink stall arrive once, in order, payload intact.
// The tap only observes accepted transfers, so presented-payload
// stability during the stall is verified through the eventual
// payload + exactly-once + order, not cycle-by-cycle sampling.
fn stall_stability(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let sh = h.shared.clone();
        ctx.wait_cycles(2).await;
        send(&ctx, h.refill_seqr.clone(), PL2RefillPush { line_addr: 0x2000, line_data: line_seed(0x2000) }).await;
        ctx.wait_cycles(3).await;
        // Two hit loads queued behind a stalled load-resp sink.
        h.load_resp_sink.borrow_mut().stall = true;
        for (idx, off) in [(1usize, 0u64), (2, 8)] {
            expect_load(&ctx, &h, idx, false,
                (extract(&line_seed(0x2000), off as usize, 8), 0, false, DCACHE_BEAT_ZERO));
            send(&ctx, h.load_seqr.clone(), load_req(0x2000 + off, 8, idx)).await;
        }
        ctx.wait_cycles(8).await;
        check(&ctx, sh.load_resp.borrow().is_empty(), "no load resp transfer under stall".into());
        h.load_resp_sink.borrow_mut().stall = false;
        wait_load_resp(&ctx, &h, 2).await;
        check(&ctx, sh.load_resp.borrow()[0].idx == 1 && sh.load_resp.borrow()[1].idx == 2,
            "queued load responses must retain order under stall".into());
        // Ack + departure queued behind stalled sinks: exactly one each.
        h.ack_sink.borrow_mut().stall = true;
        h.evict_sink.borrow_mut().stall = true;
        send(&ctx, h.ctrl_seqr.clone(), CacheCtrlCmd { op: CBO_FLUSH, line_addr: 0x2000, tag: 42 }).await;
        ctx.wait_cycles(8).await;
        check(&ctx, sh.ack.borrow().is_empty() && sh.evict.borrow().is_empty(),
            "no ack/departure transfer under stall".into());
        h.ack_sink.borrow_mut().stall = false;
        h.evict_sink.borrow_mut().stall = false;
        let sh2 = sh.clone();
        wait_until(&ctx, "ack after stall", 100, move || sh2.ack.borrow().len() >= 1).await;
        let sh2 = sh.clone();
        wait_until(&ctx, "evict after stall", 100, move || sh2.evict.borrow().len() >= 1).await;
        check(&ctx, sh.ack.borrow()[0].tag == 42 && sh.evict.borrow()[0].line_addr == 0x2000,
            "ack/departure payload must survive stall".into());
        // Absent-line flush: ack exactly once, no departure (3.7).
        send(&ctx, h.ctrl_seqr.clone(), CacheCtrlCmd { op: CBO_FLUSH, line_addr: 0x2000, tag: 43 }).await;
        let sh2 = sh.clone();
        wait_until(&ctx, "absent flush ack", 100, move || sh2.ack.borrow().len() >= 2).await;
        ctx.wait_cycles(6).await;
        check(&ctx, sh.evict.borrow().len() == 1, "absent line must not depart twice".into());
        // Refresh causes no departure (3.7).
        send(&ctx, h.refill_seqr.clone(), PL2RefillPush { line_addr: 0x2040, line_data: line_seed(0x2040) }).await;
        ctx.wait_cycles(3).await;
        send(&ctx, h.refill_seqr.clone(), PL2RefillPush { line_addr: 0x2040, line_data: line_seed(0x2040) }).await;
        ctx.wait_cycles(6).await;
        check(&ctx, sh.evict.borrow().len() == 1, "refresh must cause no departure".into());
        // Drain payload stability: two absorbed entries, oldest first,
        // masks/data intact after a long drain stall.
        h.pl2_store_sink.borrow_mut().stall = true;
        expect_store(&ctx, &h, 10, false, (0, false));
        send(&ctx, h.store_seqr.clone(), store_req(0x2100, 4, 0xAAAA_BBBB, 10)).await;
        expect_store(&ctx, &h, 11, false, (0, false));
        send(&ctx, h.store_seqr.clone(), store_req(0x2140, 2, 0x1234, 11)).await;
        wait_store_resp(&ctx, &h, 2).await;
        ctx.wait_cycles(8).await;
        check(&ctx, sh.pl2_store_req.borrow().is_empty(), "no drain transfer under stall".into());
        h.pl2_store_sink.borrow_mut().stall = false;
        let sh2 = sh.clone();
        wait_until(&ctx, "drains after stall", 100, move || sh2.pl2_store_req.borrow().len() >= 2).await;
        {
            let d = sh.pl2_store_req.borrow().clone();
            check(&ctx, d[0].phys_addr == 0x2100 && d[0].line_mask == 0xF
                && extract(&d[0].line_data, 0, 4) == 0xAAAA_BBBB,
                "oldest drain payload must survive stall".into());
            check(&ctx, d[1].phys_addr == 0x2140 && d[1].line_mask == 0x3
                && extract(&d[1].line_data, 0, 2) == 0x1234,
                "younger drain payload must survive stall".into());
        }
        ctx.wait_cycles(10).await;
        check(&ctx, sh.load_resp.borrow().len() == 2 && sh.store_resp.borrow().len() == 2
            && sh.ack.borrow().len() == 2 && sh.evict.borrow().len() == 1,
            "exactly-once totals after stall stability scenario".into());
    })
}

// ---------------------------------------------------------------- V3 initial / reset state
// The legacy CL has no reset port; the CL generated reset (Sim::
// tick_reset, exercised standalone below) and fresh construction
// share the all-default state. This scenario checks the spec 6.3
// post-reset observables in the UVM env: no spurious transfers,
// empty Sbuffer, no resident line, first load misses.
fn reset_initial(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let sh = h.shared.clone();
        ctx.wait_cycles(10).await;
        check(&ctx, sh.load_resp.borrow().is_empty() && sh.store_resp.borrow().is_empty()
            && sh.probe_resp.borrow().is_empty() && sh.ack.borrow().is_empty()
            && sh.evict.borrow().is_empty() && sh.pl2_load_req.borrow().is_empty()
            && sh.pl2_store_req.borrow().is_empty(),
            "reset must produce no response or departure (6.3)".into());
        check(&ctx, h.sbuf_empty.call(()), "Sbuffer empty after reset".into());
        check(&ctx, h.dut.borrow().peek_line(0x2000).is_none(), "no resident line after reset".into());
        expect_load(&ctx, &h, 1, false, (extract(&line_seed(0x2000), 0, 4), 0, false, DCACHE_BEAT_ZERO));
        send(&ctx, h.load_seqr.clone(), load_req(0x2000, 4, 1)).await;
        wait_pl2_load_req(&ctx, &h, 1).await;
        check(&ctx, sh.pl2_load_req.borrow()[0].want_refill, "first load after reset must miss".into());
        send(&ctx, h.pl2_load_resp_seqr.clone(), L1DPL2LoadResp {
            idx: 1, data: extract(&line_seed(0x2000), 0, 4), phys_addr: 0x2000, size: 4,
            cflow_hint: 1, ..L1DPL2LoadResp::default()
        }).await;
        wait_load_resp(&ctx, &h, 1).await;
    })
}

// ---------------------------------------------------------------- tests
#[test]
fn uvm_directed_core() {
    let (result, _shared) = run_scenario("l1d_uvm_directed_core", 1, directed_core);
    assert!(result.passed, "{}", result.report);
}

#[test]
fn uvm_sbuffer_order() {
    let (result, _shared) = run_scenario("l1d_uvm_sbuffer_order", 2, sbuffer_order);
    assert!(result.passed, "{}", result.report);
}

#[test]
fn uvm_random_seed_sweep() {
    let regression = run_regression("l1d_uvm_random", &seed_range(1, 8), |seed| {
        run_scenario("l1d_uvm_random", seed, random_refmodel).0
    });
    assert!(regression.passed(), "{}", regression.summary());
}

#[test]
fn uvm_coverage_closure() {
    // Directed + ordering + random seeds, coverage merged across runs
    // (caller-owned merge per ratchet-verify regression semantics).
    let mut merged: Option<Coverage> = None;
    let mut absorb = |shared: &Rc<Shared>| {
        let cov = shared.coverage.borrow();
        match &mut merged {
            None => {
                let mut fresh = Coverage::new();
                fresh.merge(&cov);
                merged = Some(fresh);
            }
            Some(m) => m.merge(&cov),
        }
    };
    let (r1, s1) = run_scenario("l1d_uvm_directed_core", 1, directed_core);
    assert!(r1.passed, "{}", r1.report);
    absorb(&s1);
    let (r2, s2) = run_scenario("l1d_uvm_sbuffer_order", 2, sbuffer_order);
    assert!(r2.passed, "{}", r2.report);
    absorb(&s2);
    // V1: fault/class matrix (crosses + transitions) and spec probes
    // (spec-probe bins) are part of the closure set.
    for (name, seed, scenario) in [
        ("l1d_uvm_fault_matrix", 11, fault_matrix as Scenario),
        ("spec_nc_relay", 3, spec_nc_relay_no_sbuf_overlay as Scenario),
        ("spec_partial_zero", 4, spec_partial_zero_supplies_zero_bytes as Scenario),
        ("spec_probe_hit", 5, spec_probe_hit_excludes_sbuf_coverage as Scenario),
        ("uvm_barrier_drain", 6, spec_younger_store_no_drain_before_barrier as Scenario),
        ("spec_ordered_store_f4", 14, spec_ordered_store_carries_fields_and_exok as Scenario),
        ("l1d_uvm_stall_stability", 12, stall_stability as Scenario),
        ("l1d_uvm_reset_initial", 13, reset_initial as Scenario),
    ] {
        let (r, s) = run_scenario(name, seed, scenario);
        assert!(r.passed, "{name}: {}", r.report);
        absorb(&s);
    }
    for seed in seed_range(1, 8) {
        let (r, s) = run_scenario("l1d_uvm_random", seed, random_refmodel);
        assert!(r.passed, "seed {seed}: {}", r.report);
        absorb(&s);
    }
    // V2: evicting-pool breadth seeds.
    for seed in seed_range(1, 4) {
        let (r, s) = run_scenario("l1d_uvm_random_breadth", seed, random_breadth);
        assert!(r.passed, "breadth seed {seed}: {}", r.report);
        absorb(&s);
    }
    let merged = merged.expect("coverage");
    for line in merged.report_lines() {
        eprintln!("coverage: {line}");
    }
    assert!(merged.unhit().is_empty(),
        "coverage not closed: unhit {:?}\n{}", merged.unhit(), merged.report_lines().join("\n"));
}

#[test]
fn spec_nc_relay_must_not_overlay_sbuffer() {
    let (result, _s) = run_scenario("spec_nc_relay", 3, spec_nc_relay_no_sbuf_overlay);
    assert!(result.passed, "{}", result.report);
}

#[test]
fn spec_partial_cbo_zero_must_supply_zero_bytes() {
    let (result, _s) = run_scenario("spec_partial_zero", 4, spec_partial_zero_supplies_zero_bytes);
    assert!(result.passed, "{}", result.report);
}

#[test]
fn spec_probe_hit_must_exclude_sbuffer_coverage() {
    let (result, _s) = run_scenario("spec_probe_hit", 5, spec_probe_hit_excludes_sbuf_coverage);
    assert!(result.passed, "{}", result.report);
}

#[test]
fn uvm_barrier_drain_order() {
    let (result, _s) = run_scenario("uvm_barrier_drain", 6, spec_younger_store_no_drain_before_barrier);
    assert!(result.passed, "{}", result.report);
}

#[test]
fn spec_ordered_store_must_carry_beat_bankmap_excl_and_relay_exok() {
    let (result, _s) = run_scenario("spec_ordered_store_f4", 14, spec_ordered_store_carries_fields_and_exok);
    assert!(result.passed, "{}", result.report);
}

#[test]
fn uvm_fault_matrix() {
    let (result, _s) = run_scenario("l1d_uvm_fault_matrix", 11, fault_matrix);
    assert!(result.passed, "{}", result.report);
}

#[test]
fn uvm_random_breadth_sweep() {
    let regression = run_regression("l1d_uvm_random_breadth", &seed_range(1, 8), |seed| {
        run_scenario("l1d_uvm_random_breadth", seed, random_breadth).0
    });
    assert!(regression.passed(), "{}", regression.summary());
}

#[test]
fn v3_stall_stability_exactly_once() {
    let (result, _s) = run_scenario("l1d_uvm_stall_stability", 12, stall_stability);
    assert!(result.passed, "{}", result.report);
}

#[test]
fn v3_reset_initial_state() {
    let (result, _s) = run_scenario("l1d_uvm_reset_initial", 13, reset_initial);
    assert!(result.passed, "{}", result.report);
}

// ---------------------------------------------------------------- V3 standalone: reset + default geometry
// The UVM executor's phase jump does not reset the DUT, so reset
// stimulus (spec 6.3) and the spec-default geometry (64 sets x 8
// ways, R=3, ResponseBufferDepth=16, NumSbufLines=16; spec 7) run
// on a bare Sim with taps as monitors.
macro_rules! mini_env {
    ($dut_ty:ty) => {{
        let mut sim = Sim::new();
        let dut = sim.add_named("l1d", <$dut_ty>::construct());
        let snoop_ack_sink = sim.add_named("snoop_ack_sink", SnoopAckSinkCL::construct());
        bind_l1d_snoop_ack_sink(&dut, &snoop_ack_sink);
        let load_resp_sink = sim.add_named("load_resp_sink", LoadRespSink::construct());
        let store_resp_sink = sim.add_named("store_resp_sink", StoreRespSink::construct());
        let probe_resp_sink = sim.add_named("probe_resp_sink", ProbeRespSink::construct());
        let pl2_load_sink = sim.add_named("pl2_load_sink", Pl2LoadSink::construct());
        let pl2_store_sink = sim.add_named("pl2_store_sink", Pl2StoreSink::construct());
        let ack_sink = sim.add_named("ack_sink", AckSink::construct());
        let evict_sink = sim.add_named("evict_sink", EvictSink::construct());
        let paired_status_sink = sim.add_named("paired_status_sink", PairedStatusSink::construct());
        let paired_resp_sink = sim.add_named("paired_resp_sink", PairedRespSink::construct());
        let spec_sink = sim.add_named("spec_sink", SpecLookupSinkCL::construct());
        {
            let mut d = dut.borrow_mut();
            bind(&mut d.lsq_dcache_paired_status, &paired_status_sink, PairedStatusSink::recv_ref());
            bind(&mut d.lsq_dcache_paired_load_resp, &paired_resp_sink, PairedRespSink::recv_ref());
            bind(&mut d.pl2_lookup, &spec_sink, SpecLookupSinkCL::pl2_lookup_in_ref());
            bind(&mut d.pl2_resolve, &spec_sink, SpecLookupSinkCL::pl2_resolve_in_ref());
            bind(&mut d.lsq_dcache_load_resp, &load_resp_sink, LoadRespSink::recv_ref());
            bind(&mut d.lsq_dcache_store_resp, &store_resp_sink, StoreRespSink::recv_ref());
            bind(&mut d.lsq_dcache_va_probe_resp, &probe_resp_sink, ProbeRespSink::recv_ref());
            bind(&mut d.l1d_pl2_load_req, &pl2_load_sink, Pl2LoadSink::recv_ref());
            bind(&mut d.l1d_pl2_store_req, &pl2_store_sink, Pl2StoreSink::recv_ref());
            bind(&mut d.cache_ctrl_ack, &ack_sink, AckSink::recv_ref());
            bind(&mut d.evict_notify, &evict_sink, EvictSink::recv_ref());
        }
        let load_resp_tap = sim.tap(&dut.borrow().lsq_dcache_load_resp.clone(), "load_resp");
        let pl2_load_tap = sim.tap(&dut.borrow().l1d_pl2_load_req.clone(), "pl2_load_req");
        let ack_tap = sim.tap(&dut.borrow().cache_ctrl_ack.clone(), "ack");
        let evict_tap = sim.tap(&dut.borrow().evict_notify.clone(), "evict");
        macro_rules! ext {
            ($req:ty, $callee:ident) => {{
                let mut caller = Caller::<$req, ()>::unbound();
                bind(&mut caller, &dut, <$dut_ty>::$callee());
                sim.declare_external(&caller);
                caller
            }};
        }
        let load_in = ext!(LoadToDCacheReq, lsq_dcache_load_pa_req_ref);
        let store_in = ext!(StoreToDCacheReq, lsq_dcache_store_pa_req_ref);
        let refill_in = ext!(PL2RefillPush, pl2_refill_push_ref);
        let ctrl_in = ext!(CacheCtrlCmd, cache_ctrl_cmd_ref);
        let mut sbuf_empty = Caller::<(), bool>::unbound();
        bind(&mut sbuf_empty, &dut, <$dut_ty>::sbuf_empty_ref());
        sim.declare_external(&sbuf_empty);
        sim.elaborate().expect("elaborate mini L1D env");
        (sim, dut, load_in, store_in, refill_in, ctrl_in, sbuf_empty,
         load_resp_tap, pl2_load_tap, ack_tap, evict_tap,
         load_resp_sink, store_resp_sink, pl2_store_sink)
    }};
}

#[test]
fn v3_reset_clears_state_mid_traffic() {
    // Spec 6.3: synchronous reset clears line validity, Sbuffer and
    // queues; it produces no response or departure. Peers are
    // quiesced before reset (no outstanding PL2 demand here).
    let (mut sim, dut, load_in, store_in, refill_in, _ctrl_in, sbuf_empty,
         load_resp_tap, pl2_load_tap, ack_tap, evict_tap,
         _lrs, _srs, pl2_store_sink) = mini_env!(Dut);
    pl2_store_sink.borrow_mut().stall = true;
    sim.tick_with(|| refill_in.call(PL2RefillPush { line_addr: 0x2000, line_data: line_seed(0x2000) }));
    for _ in 0..3 { sim.tick(); }
    sim.tick_with(|| store_in.call(store_req(0x2100, 4, 0x1234, 1)));
    for _ in 0..3 { sim.tick(); }
    assert!(!sbuf_empty.call(()), "precondition: live Sbuffer entry");
    assert!(dut.borrow().peek_line(0x2000).is_some(), "precondition: resident line");
    while load_resp_tap.try_recv().is_some() {}
    while ack_tap.try_recv().is_some() {}
    while evict_tap.try_recv().is_some() {}
    sim.tick_reset();
    for _ in 0..6 { sim.tick(); }
    assert!(sbuf_empty.call(()), "reset must clear Sbuffer (6.3)");
    assert!(dut.borrow().peek_line(0x2000).is_none(), "reset must clear line validity (6.3)");
    assert!(dut.borrow().peek_line(0x2100).is_none(), "reset must drop buffered bytes (6.3)");
    assert!(load_resp_tap.try_recv().is_none(), "reset produces no load response (6.3)");
    assert!(ack_tap.try_recv().is_none(), "reset produces no ack (6.3)");
    assert!(evict_tap.try_recv().is_none(), "reset produces no departure (6.3)");
    // First load after reset misses to PL2 with want_refill.
    sim.tick_with(|| load_in.call(load_req(0x2000, 4, 2)));
    let mut fwd = None;
    for _ in 0..6 {
        sim.tick();
        if let Some(ev) = pl2_load_tap.try_recv() { fwd = Some(ev.args); break; }
    }
    let fwd = fwd.expect("load after reset must forward to PL2");
    assert!(fwd.want_refill && fwd.idx == 2, "post-reset miss form: {fwd:?}");
}

#[test]
fn v3_default_geometry_smoke() {
    // Spec 7 defaults: 64 sets, 8 ways, R=3 read ports,
    // ResponseBufferDepth=16, NumSbufLines=16.
    type DefaultDut = L1DCacheCL<64, 8, 3, 16, 16>;
    let (mut sim, dut, load_in, store_in, refill_in, ctrl_in, sbuf_empty,
         load_resp_tap, _plt, ack_tap, evict_tap,
         _lrs, _srs, _pss) = mini_env!(DefaultDut);
    assert!(sbuf_empty.call(()));
    // Fill one line in set 0 and one aliasing set-0 line; both
    // resident in an 8-way set (no departure).
    sim.tick_with(|| refill_in.call(PL2RefillPush { line_addr: 0x1_0000, line_data: line_seed(0x1_0000) }));
    for _ in 0..3 { sim.tick(); }
    sim.tick_with(|| refill_in.call(PL2RefillPush { line_addr: 0x2_0000, line_data: line_seed(0x2_0000) }));
    for _ in 0..4 { sim.tick(); }
    assert!(evict_tap.try_recv().is_none(), "8-way set must hold both lines");
    sim.tick_with(|| load_in.call(load_req(0x1_0000, 8, 1)));
    let mut resp = None;
    for _ in 0..8 {
        sim.tick();
        if let Some(ev) = load_resp_tap.try_recv() { resp = Some(ev.args); break; }
    }
    let resp = resp.expect("default-geometry hit response");
    assert_eq!(resp.data, extract(&line_seed(0x1_0000), 0, 8));
    assert_eq!(resp.fault, 0);
    // Store absorb + drain, then ctrl inval ack + departure once.
    sim.tick_with(|| store_in.call(store_req(0x1_0040, 4, 0x99, 2)));
    for _ in 0..8 { sim.tick(); }
    assert!(sbuf_empty.call(()), "default-geometry Sbuffer drains");
    sim.tick_with(|| ctrl_in.call(CacheCtrlCmd { op: CBO_INVAL, line_addr: 0x1_0000, tag: 5 }));
    let (mut ack, mut evict) = (None, None);
    for _ in 0..8 {
        sim.tick();
        if ack.is_none() { ack = ack_tap.try_recv().map(|e| e.args); }
        if evict.is_none() { evict = evict_tap.try_recv().map(|e| e.args); }
    }
    assert_eq!(ack.expect("ctrl ack").tag, 5);
    assert_eq!(evict.expect("departure").line_addr, 0x1_0000);
    assert!(dut.borrow().peek_line(0x1_0000).is_none());
    assert!(dut.borrow().peek_line(0x2_0000).is_some(), "other way untouched");
}

// ---------------------------------------------------------------- V3 config rejection (spec 7.1)
#[test]
#[should_panic(expected = "NUM_SETS must be pow2")]
fn v3_config_rejects_non_pow2_sets() {
    let _ = L1DCacheCL::<3, 2, 2, 4, 4>::construct();
}

#[test]
#[should_panic(expected = "ASSOC must be pow2")]
fn v3_config_rejects_non_pow2_assoc() {
    let _ = L1DCacheCL::<4, 3, 2, 4, 4>::construct();
}

#[test]
#[should_panic(expected = "no-alias VIPT violated")]
fn v3_config_rejects_capacity_over_page() {
    // NumSets x CacheBlkSize = 128 x 64 > 2^PageOffsetWidth (7.1).
    let _ = L1DCacheCL::<128, 2, 2, 4, 4>::construct();
}

#[test]
#[should_panic]
fn v3_config_rejects_zero_response_depth() {
    let _ = L1DCacheCL::<4, 2, 2, 0, 4>::construct();
}

#[test]
#[should_panic]
fn v3_config_rejects_zero_read_ports() {
    let _ = L1DCacheCL::<4, 2, 0, 4, 4>::construct();
}

// Note: NUM_SBUF non-power-of-two is also rejected by construct(),
// although spec 7.1 requires only a positive Sbuffer depth. Recorded
// as an over-restriction limit, not a red probe: 7.1 states required
// rejections, and a power-of-two Sbuffer is a plausible HW choice
// the spec does not explicitly forbid.
#[test]
#[should_panic(expected = "NUM_SBUF must be pow2")]
fn v3_config_rejects_non_pow2_sbuf_documented_limit() {
    let _ = L1DCacheCL::<4, 2, 2, 4, 3>::construct();
}

/// Spec 7.1: "The set count and associativity are powers of two and
/// at least two." A 1-way configuration must be rejected.
#[test]
fn spec_config_must_reject_assoc_one() {
    let r = std::panic::catch_unwind(|| L1DCacheCL::<4, 1, 2, 4, 4>::construct());
    assert!(r.is_err(), "ASSOC=1 accepted; spec 7.1 requires associativity at least two");
}

/// Spec 7.1: set count at least two.
#[test]
fn spec_config_must_reject_sets_one() {
    let r = std::panic::catch_unwind(|| L1DCacheCL::<1, 2, 2, 4, 4>::construct());
    assert!(r.is_err(), "NUM_SETS=1 accepted; spec 7.1 requires set count at least two");
}

/// Spec 7.1: "The response pool holds at least R x 4 entries" and
/// spec 7 default ResponseBufferDepth=16. R=3 with depth 4 (the
/// legacy default parameter value) must be rejected.
#[test]
fn spec_config_must_reject_response_depth_below_r_times_4() {
    let r = std::panic::catch_unwind(|| L1DCacheCL::<64, 8, 3, 4, 16>::construct());
    assert!(r.is_err(), "RESP_DEPTH=4 with R=3 accepted; spec 7.1 requires at least R x 4 = 12");
}
