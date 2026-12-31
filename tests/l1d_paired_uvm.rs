//! UVM-style verification environment for the L1DCache paired
//! VA/PA load path (slice I2, V4 extension).
//!
//! Methodology: hw-dev `impl-verify` (expected values derive from
//! `docs/spec/block/L1DCache_Block_Spec.md` and
//! `docs/adr/ADR-0005-l1d-paired-load.md`, never from the DUT) +
//! Ratchet `ratchet-uvm-verify` (agents with sequencer/driver, tap
//! monitors -> analysis ports, tagged scoreboards, reference
//! model, functional coverage with outcome transitions,
//! constrained-random sequences, seed regression).
//!
//! Scope is the standalone L1D side of the paired interface
//! (spec 1.1/1.3/1.4/1.6, 2.4/2.5/2.9, 3.3, 4.2): prologue joint
//! acceptance/refusal, C1 direct-DTLB continuation (Q2 ruling: no
//! DTLBProbe join), fixed C3 status slot, C4 reserved fast return,
//! way prediction, tid/cflow keying and the response pool. The
//! LSQ/DTLB/MMU neighbours are modelled by the sequence agents;
//! the legacy probe trio and independent PA read remain live and
//! are spot-checked for coexistence. Cycle checks use monitor
//! timestamps: status at prologue+3, fast data at prologue+4,
//! recovery data no earlier than prologue+5.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use nova::cl::l1dcache::{bind_l1d_snoop_ack_sink, L1DCacheCL, SnoopAckSinkCL, SpecLookupSinkCL};
use nova::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, DcacheBankByte, EvictNotify, L1DPL2LoadReq,
    L1DPL2LoadResp, L1DPL2StoreReq, LoadDCacheResp, LoadToDCacheReq, PL2RefillPush,
    PairedLoadContinuation, PairedLoadPrologue, PairedLoadResp, PairedLoadStatus, StoreDCacheResp,
    StoreToDCacheReq, CACHE_LINE_ZERO, CBO_INVAL, CBO_NONE, DCACHE_BANK_MAP_EMPTY,
    DCACHE_BEAT_ZERO, MEM_TYPE_CACHEABLE, MEM_TYPE_NC,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, ExternalId, PendingBatch, Sim, TapReceiver};
use ratchet_verify::prelude::*;

// 16 sets x 2 ways, 3 read lanes (spec R), 12-deep response pool
// (spec 7.1 minimum R x 4), 4-entry Sbuffer: small enough that
// pool-full refusal and same-set way behaviour are reachable.
type Dut = L1DCacheCL<16, 2, 3, 12, 4, 8>;

// ---------------------------------------------------------------- sinks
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
sink!(LoadRespSink, LoadDCacheResp);
sink!(StoreRespSink, StoreDCacheResp);
sink!(Pl2LoadSink, L1DPL2LoadReq);
sink!(Pl2StoreSink, L1DPL2StoreReq);
sink!(AckSink, CacheCtrlAck);
sink!(EvictSink, EvictNotify);
sink!(StatusSink, PairedLoadStatus);
sink!(PairedRespSink, PairedLoadResp);

// ---------------------------------------------------------------- coverage
const OUTCOME_BINS: &[&str] = &[
    "cancel", "nc_no_demand", "miss_pl2", "hit_recovery", "hit_fast", "wrong_pred",
    "multi_match", "bank_conflict", "multi_sector", "sbuf_cover", "hazard_retry",
    "late_inval", "late_cont_drop", "refusal", "stalled_resp", "pipeline_group",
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
    outcome: Coverpoint<String>,
    prediction: Coverpoint<String>,
    status_class: Coverpoint<String>,
    cross: NCross,
    trans: Transitions,
}
impl Coverage {
    fn new() -> Self {
        let outcome = cov("paired_outcome", OUTCOME_BINS)
            .illegal("data_on_time_without_hit", |v: &String| {
                v == "data_on_time_without_hit"
            })
            .illegal("duplicate_status", |v: &String| v == "duplicate_status")
            .illegal("duplicate_echo", |v: &String| v == "duplicate_echo");
        let prediction = cov("paired_prediction", &["none", "correct", "wrong", "multi"]);
        let status_class = cov(
            "paired_status_class",
            &["hit_fast", "hit_slow", "miss_slow", "cancel_slow"],
        );
        let cross = NCross::new("paired_prediction_x_status")
            .axis("prediction", &["none", "correct", "wrong", "multi"])
            .axis("status", &["hit_fast", "hit_slow", "miss_slow", "cancel_slow"])
            // A fast return requires a correct prediction (4.2);
            // a cancelled/NC slot never carries a prediction
            // verdict into the status class used here.
            .ignore(&["none", "hit_fast"])
            .ignore(&["wrong", "hit_fast"])
            .ignore(&["multi", "hit_fast"]);
        // Outcome transition bins follow the directed sequence
        // order; the random sequence samples the same stream.
        let mut trans = Transitions::new("paired_outcome_transitions", OUTCOME_BINS);
        for (from, to) in [
            ("cancel", "nc_no_demand"),
            ("nc_no_demand", "miss_pl2"),
            ("miss_pl2", "hit_recovery"),
            ("hit_recovery", "hit_fast"),
            ("hit_fast", "wrong_pred"),
            ("wrong_pred", "multi_match"),
            ("multi_match", "hit_fast"),
            ("hit_fast", "bank_conflict"),
            ("bank_conflict", "multi_sector"),
            ("multi_sector", "sbuf_cover"),
            ("sbuf_cover", "hazard_retry"),
            ("hazard_retry", "late_inval"),
            ("late_inval", "late_cont_drop"),
            ("late_cont_drop", "refusal"),
            ("refusal", "stalled_resp"),
            ("stalled_resp", "pipeline_group"),
            ("pipeline_group", "miss_pl2"),
            ("miss_pl2", "pipeline_group"),
        ] {
            trans = trans.transition(from, to);
        }
        Coverage { outcome, prediction, status_class, cross, trans }
    }
    fn sample_outcome(&mut self, label: &str) {
        let _ = self.outcome.sample(&label.to_string());
        let _ = self.trans.sample_label(label);
    }
    fn sample_prediction(&mut self, pred: &str, status: &str) {
        let _ = self.prediction.sample(&pred.to_string());
        let _ = self.status_class.sample(&status.to_string());
        let _ = self.cross.sample_labels(&[pred, status]);
    }
    fn unhit(&self) -> Vec<String> {
        let mut u = self.outcome.unhit_labels();
        for (name, cp) in [
            ("prediction", &self.prediction),
            ("status_class", &self.status_class),
        ] {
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
        for l in self.trans.unhit_labels() {
            u.push(format!("trans:{l}"));
        }
        u
    }
    fn report_lines(&self) -> Vec<String> {
        vec![
            self.outcome.report_line(),
            self.prediction.report_line(),
            self.status_class.report_line(),
            self.cross.report_line(),
            self.trans.report_line(),
        ]
    }
}

// ---------------------------------------------------------------- shared state
type Key = (usize, usize); // (tid, cflow_hint), spec 0.3
type StatusVal = (bool, bool, usize, usize, bool); // hit, data_on_time, lane, idx, is_frag1
type RespVal = (u64, [u8; 16], u16, bool, usize); // data, beat, fault, retry, lane

struct Shared {
    status_board: RefCell<TaggedScoreboard<Key, StatusVal>>,
    resp_board: RefCell<TaggedScoreboard<Key, RespVal>>,
    coverage: RefCell<Coverage>,
    prologue_log: RefCell<Vec<(u64, PairedLoadPrologue)>>,
    cont_log: RefCell<Vec<(u64, PairedLoadContinuation)>>,
    status_log: RefCell<Vec<(u64, PairedLoadStatus)>>,
    resp_log: RefCell<Vec<(u64, PairedLoadResp)>>,
    pl2_load_log: RefCell<Vec<(u64, L1DPL2LoadReq)>>,
    load_resp_log: RefCell<Vec<LoadDCacheResp>>,
    status_seen: RefCell<HashMap<Key, usize>>,
    resp_seen: RefCell<HashMap<Key, usize>>,
    require_closure: Cell<bool>,
}
impl Shared {
    fn new() -> Rc<Self> {
        Rc::new(Shared {
            status_board: RefCell::new(TaggedScoreboard::new("paired_status")),
            resp_board: RefCell::new(TaggedScoreboard::new("paired_resp")),
            coverage: RefCell::new(Coverage::new()),
            prologue_log: RefCell::new(Vec::new()),
            cont_log: RefCell::new(Vec::new()),
            status_log: RefCell::new(Vec::new()),
            resp_log: RefCell::new(Vec::new()),
            pl2_load_log: RefCell::new(Vec::new()),
            load_resp_log: RefCell::new(Vec::new()),
            status_seen: RefCell::new(HashMap::new()),
            resp_seen: RefCell::new(HashMap::new()),
            require_closure: Cell::new(false),
        })
    }
    fn outcome(&self, label: &str) {
        self.coverage.borrow_mut().sample_outcome(label);
    }
    fn prediction(&self, pred: &str, status: &str) {
        self.coverage.borrow_mut().sample_prediction(pred, status);
    }
    fn prologue_cycle(&self, key: Key) -> Option<u64> {
        self.prologue_log
            .borrow()
            .iter()
            .rev()
            .find(|(_, p)| (p.tid, p.cflow_hint) == key)
            .map(|(c, _)| *c)
    }
    fn status_of(&self, key: Key) -> Option<(u64, PairedLoadStatus)> {
        self.status_log
            .borrow()
            .iter()
            .rev()
            .find(|(_, s)| (s.tid, s.cflow_hint) == key)
            .copied()
    }
    fn resp_of(&self, key: Key) -> Option<(u64, PairedLoadResp)> {
        self.resp_log
            .borrow()
            .iter()
            .rev()
            .find(|(_, r)| (r.tid, r.cflow_hint) == key)
            .copied()
    }
}

#[derive(Clone)]
#[allow(dead_code)]
struct Handles {
    shared: Rc<Shared>,
    prologue_seqr: Sequencer<PairedLoadPrologue, ()>,
    cont_seqr: Sequencer<PairedLoadContinuation, ()>,
    refill_seqr: Sequencer<PL2RefillPush, ()>,
    store_seqr: Sequencer<StoreToDCacheReq, ()>,
    ctrl_seqr: Sequencer<CacheCtrlCmd, ()>,
    pl2_resp_seqr: Sequencer<L1DPL2LoadResp, ()>,
    load_seqr: Sequencer<LoadToDCacheReq, ()>,
    paired_resp_sink: CompHandle<PairedRespSink>,
    pl2_store_sink: CompHandle<Pl2StoreSink>,
    dut: CompHandle<Dut>,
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
        spawn_ready_valid_driver(ctx, self.name, self.ext, self.caller.clone(), self.seqr.port(), |_, _| ());
    }
}
struct Taps {
    prologue: Option<TapReceiver<PairedLoadPrologue, ()>>,
    cont: Option<TapReceiver<PairedLoadContinuation, ()>>,
    status: Option<TapReceiver<PairedLoadStatus, ()>>,
    resp: Option<TapReceiver<PairedLoadResp, ()>>,
    pl2_load: Option<TapReceiver<L1DPL2LoadReq, ()>>,
    load_resp: Option<TapReceiver<LoadDCacheResp, ()>>,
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
        monitor!(self.taps.prologue, "mon_prologue", PairedLoadPrologue,
            |sh: &Rc<Shared>, c: &Ctx, m: &PairedLoadPrologue| {
                sh.prologue_log.borrow_mut().push((c.cycle(), *m));
            });
        monitor!(self.taps.cont, "mon_cont", PairedLoadContinuation,
            |sh: &Rc<Shared>, c: &Ctx, m: &PairedLoadContinuation| {
                sh.cont_log.borrow_mut().push((c.cycle(), *m));
            });
        monitor!(self.taps.status, "mon_status", PairedLoadStatus,
            |sh: &Rc<Shared>, c: &Ctx, m: &PairedLoadStatus| {
                if m.data_on_time && !m.hit {
                    let _ = sh.coverage.borrow_mut().outcome
                        .sample(&"data_on_time_without_hit".to_string());
                    c.error(format!(
                        "illegal: data_on_time without hit tid {} cflow {} (spec 1.3/4.2)",
                        m.tid, m.cflow_hint
                    ));
                }
                let key = (m.tid, m.cflow_hint);
                let n = {
                    let mut seen = sh.status_seen.borrow_mut();
                    let e = seen.entry(key).or_insert(0);
                    *e += 1;
                    *e
                };
                if n > 1 {
                    let _ = sh.coverage.borrow_mut().outcome
                        .sample(&"duplicate_status".to_string());
                    c.error(format!(
                        "exactly-once violated: status tid {} cflow {} x{n} (spec 1.3)",
                        m.tid, m.cflow_hint
                    ));
                }
                sh.status_board.borrow_mut().write_actual(
                    c, key, (m.hit, m.data_on_time, m.lane, m.idx, m.is_frag1));
                sh.status_log.borrow_mut().push((c.cycle(), *m));
            });
        monitor!(self.taps.resp, "mon_resp", PairedLoadResp,
            |sh: &Rc<Shared>, c: &Ctx, m: &PairedLoadResp| {
                let key = (m.tid, m.cflow_hint);
                let n = {
                    let mut seen = sh.resp_seen.borrow_mut();
                    let e = seen.entry(key).or_insert(0);
                    *e += 1;
                    *e
                };
                if n > 1 {
                    let _ = sh.coverage.borrow_mut().outcome
                        .sample(&"duplicate_echo".to_string());
                    c.error(format!(
                        "exactly-once violated: echo tid {} cflow {} x{n} (spec 1.6)",
                        m.tid, m.cflow_hint
                    ));
                }
                sh.resp_board.borrow_mut().write_actual(
                    c, key, (m.data, m.beat_data, m.fault, m.retry, m.lane));
                sh.resp_log.borrow_mut().push((c.cycle(), *m));
            });
        monitor!(self.taps.pl2_load, "mon_pl2_load", L1DPL2LoadReq,
            |sh: &Rc<Shared>, c: &Ctx, m: &L1DPL2LoadReq| {
                sh.pl2_load_log.borrow_mut().push((c.cycle(), *m));
            });
        monitor!(self.taps.load_resp, "mon_load_resp", LoadDCacheResp,
            |sh: &Rc<Shared>, _c: &Ctx, m: &LoadDCacheResp| {
                sh.load_resp_log.borrow_mut().push(*m);
            });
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
        sh.status_board.borrow_mut().check(ctx);
        sh.resp_board.borrow_mut().check(ctx);
        if sh.require_closure.get() {
            let unhit = sh.coverage.borrow().unhit();
            if !unhit.is_empty() {
                ctx.error(format!("coverage not closed, unhit: {}", unhit.join(", ")));
            }
        }
    }
    fn report(&mut self, ctx: &Ctx) {
        for line in self.handles.shared.coverage.borrow().report_lines() {
            ctx.info(line);
        }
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

fn run_scenario(name: &str, seed: u64, scenario: Scenario) -> (TestResult, Rc<Shared>) {
    let mut sim = Sim::new();
    let dut = sim.add_named("l1d", Dut::construct());
    let snoop_ack_sink = sim.add_named("snoop_ack_sink", SnoopAckSinkCL::construct());
    bind_l1d_snoop_ack_sink(&dut, &snoop_ack_sink);
    let load_resp_sink = sim.add_named("load_resp_sink", LoadRespSink::construct());
    let store_resp_sink = sim.add_named("store_resp_sink", StoreRespSink::construct());
    let pl2_load_sink = sim.add_named("pl2_load_sink", Pl2LoadSink::construct());
    let pl2_store_sink = sim.add_named("pl2_store_sink", Pl2StoreSink::construct());
    let ack_sink = sim.add_named("ack_sink", AckSink::construct());
    let evict_sink = sim.add_named("evict_sink", EvictSink::construct());
    let status_sink = sim.add_named("status_sink", StatusSink::construct());
    let paired_resp_sink = sim.add_named("paired_resp_sink", PairedRespSink::construct());
    let spec_sink = sim.add_named("spec_sink", SpecLookupSinkCL::construct());
    {
        let mut d = dut.borrow_mut();
        bind(&mut d.lsq_dcache_load_resp, &load_resp_sink, LoadRespSink::recv_ref());
        bind(&mut d.lsq_dcache_store_resp, &store_resp_sink, StoreRespSink::recv_ref());
        bind(&mut d.l1d_pl2_load_req, &pl2_load_sink, Pl2LoadSink::recv_ref());
        bind(&mut d.l1d_pl2_store_req, &pl2_store_sink, Pl2StoreSink::recv_ref());
        bind(&mut d.cache_ctrl_ack, &ack_sink, AckSink::recv_ref());
        bind(&mut d.evict_notify, &evict_sink, EvictSink::recv_ref());
        bind(&mut d.lsq_dcache_paired_status, &status_sink, StatusSink::recv_ref());
        bind(&mut d.lsq_dcache_paired_load_resp, &paired_resp_sink, PairedRespSink::recv_ref());
        bind(&mut d.pl2_lookup, &spec_sink, SpecLookupSinkCL::pl2_lookup_in_ref());
        bind(&mut d.pl2_resolve, &spec_sink, SpecLookupSinkCL::pl2_resolve_in_ref());
    }
    let mut taps = Taps {
        prologue: None,
        cont: None,
        status: Some(sim.tap(&dut.borrow().lsq_dcache_paired_status.clone(), "status")),
        resp: Some(sim.tap(&dut.borrow().lsq_dcache_paired_load_resp.clone(), "paired_resp")),
        pl2_load: Some(sim.tap(&dut.borrow().l1d_pl2_load_req.clone(), "pl2_load_req")),
        load_resp: Some(sim.tap(&dut.borrow().lsq_dcache_load_resp.clone(), "load_resp")),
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
        ($name:literal, $req:ty, $callee:ident, $idx:expr) => {{
            let mut caller = Caller::<$req, ()>::unbound();
            bind(&mut caller, &dut, Dut::$callee($idx));
            let ext = sim.declare_external(&caller);
            let seqr = Sequencer::<$req, ()>::new($name);
            let tap = sim.tap(&caller, $name);
            let agent = Agent { name: $name, ext, caller, seqr: seqr.clone() };
            (seqr, Box::new(agent) as Box<dyn Component>, tap)
        }};
    }
    let (prologue_seqr, a1, tap_pro) =
        agent!("prologue_driver", PairedLoadPrologue, lsq_dcache_paired_prologue_ref);
    let (cont_seqr, a2, tap_cont) =
        agent!("cont_driver", PairedLoadContinuation, lsq_dcache_paired_continuation_ref);
    let (refill_seqr, a3, _t3) = agent!("refill_driver", PL2RefillPush, pl2_refill_push_ref);
    let (store_seqr, a4, _t4) = agent!("store_driver", StoreToDCacheReq, lsq_dcache_store_pa_req_ref);
    let (ctrl_seqr, a5, _t5) = agent!("ctrl_driver", CacheCtrlCmd, cache_ctrl_cmd_ref);
    let (pl2_resp_seqr, a6, _t6) = agent!("pl2_resp_driver", L1DPL2LoadResp, l1d_pl2_load_resp_ref);
    let (load_seqr, a7, _t7) = agent!("load_driver", LoadToDCacheReq, lsq_dcache_load_pa_req_ref, 0);
    taps.prologue = Some(tap_pro);
    taps.cont = Some(tap_cont);
    sim.elaborate().expect("elaborate paired L1D UVM env");
    let shared = Shared::new();
    let handles = Handles {
        shared: shared.clone(),
        prologue_seqr,
        cont_seqr,
        refill_seqr,
        store_seqr,
        ctrl_seqr,
        pl2_resp_seqr,
        load_seqr,
        paired_resp_sink,
        pl2_store_sink,
        dut,
    };
    let env = Env {
        agents: vec![a1, a2, a3, a4, a5, a6, a7],
        taps,
        handles,
        scenario,
    };
    let result = run_test(
        name,
        &mut sim,
        env,
        RunConfig::new().seed(seed).timeout_cycles(40_000).drain_cycles(60),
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
fn bank_map(spec: &[(usize, u8)]) -> [DcacheBankByte; 16] {
    let mut bm = DCACHE_BANK_MAP_EMPTY;
    for &(n, bankaddr) in spec {
        bm[n] = DcacheBankByte { present: true, bankaddr };
    }
    bm
}
fn prologue(lane: usize, tid: usize, idx: usize, cflow: usize, vaddr: u64, size: u8) -> PairedLoadPrologue {
    PairedLoadPrologue {
        lane,
        tid,
        order: 0,
        idx,
        is_frag1: false,
        cflow_hint: cflow,
        vaddr,
        size,
        use_bank_map: false,
        bank_map: DCACHE_BANK_MAP_EMPTY,
    }
}
fn continuation(p: &PairedLoadPrologue, paddr: u64, memory_type: u8) -> PairedLoadContinuation {
    PairedLoadContinuation {
        space: 0,
        lane: p.lane,
        tid: p.tid,
        cflow_hint: p.cflow_hint,
        pa_valid: true,
        paddr,
        memory_type,
    }
}
fn expect_status(ctx: &Ctx, h: &Handles, p: &PairedLoadPrologue, hit: bool, data_on_time: bool) {
    h.shared.status_board.borrow_mut().write_expected(
        ctx,
        (p.tid, p.cflow_hint),
        (hit, data_on_time, p.lane, p.idx, p.is_frag1),
    );
}
fn expect_resp(ctx: &Ctx, h: &Handles, p: &PairedLoadPrologue, data: u64) {
    h.shared.resp_board.borrow_mut().write_expected(
        ctx,
        (p.tid, p.cflow_hint),
        (data, DCACHE_BEAT_ZERO, 0, false, p.lane),
    );
}
/// One paired group: prologues in one cycle, continuations in the
/// next (C0/C1). `conts` entries are `None` for an annulled slot.
async fn paired_group(
    ctx: &Ctx,
    h: &Handles,
    pros: &[PairedLoadPrologue],
    conts: &[Option<PairedLoadContinuation>],
) {
    for p in pros {
        send_async(ctx, h.prologue_seqr.clone(), *p);
    }
    ctx.wait_cycles(1).await;
    for c in conts.iter().flatten() {
        send_async(ctx, h.cont_seqr.clone(), *c);
    }
    ctx.wait_cycles(1).await;
}
async fn wait_status(ctx: &Ctx, h: &Handles, p: &PairedLoadPrologue) {
    let sh = h.shared.clone();
    let key = (p.tid, p.cflow_hint);
    wait_until(ctx, "paired status", 100, move || sh.status_of(key).is_some()).await;
}
async fn wait_resp(ctx: &Ctx, h: &Handles, p: &PairedLoadPrologue) {
    let sh = h.shared.clone();
    let key = (p.tid, p.cflow_hint);
    wait_until(ctx, "paired resp", 200, move || sh.resp_of(key).is_some()).await;
}
async fn refill(ctx: &Ctx, h: &Handles, line: u64) {
    send(ctx, h.refill_seqr.clone(), PL2RefillPush { space: 0, line_addr: line, line_data: line_seed(line) }).await;
    ctx.wait_cycles(3).await;
}
/// Cycle-delta checks against the monitor timestamps (spec 4.2).
fn check_status_cycle(ctx: &Ctx, h: &Handles, p: &PairedLoadPrologue) {
    let key = (p.tid, p.cflow_hint);
    if let (Some(c0), Some((cs, _))) = (h.shared.prologue_cycle(key), h.shared.status_of(key)) {
        check(ctx, cs == c0 + 3, format!(
            "status cycle {cs} != prologue {c0} + 3 (spec 1.3/4.2) tid {} cflow {}",
            p.tid, p.cflow_hint));
    }
}
fn check_resp_cycle(ctx: &Ctx, h: &Handles, p: &PairedLoadPrologue, delta: u64, exact: bool) {
    let key = (p.tid, p.cflow_hint);
    if let (Some(c0), Some((cr, _))) = (h.shared.prologue_cycle(key), h.shared.resp_of(key)) {
        let ok = if exact { cr == c0 + delta } else { cr >= c0 + delta };
        check(ctx, ok, format!(
            "resp cycle {cr} vs prologue {c0} delta {delta} exact {exact} tid {} cflow {}",
            p.tid, p.cflow_hint));
    }
}

// ---------------------------------------------------------------- directed
fn directed(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let sh = h.shared.clone();
        sh.require_closure.set(true);
        ctx.wait_cycles(2).await;
        // Resident lines: A/A2 share set 0 (ways 0/1), C set 1, D set 2.
        refill(&ctx, &h, 0x2000).await;
        refill(&ctx, &h, 0x11000).await;
        refill(&ctx, &h, 0x2040).await;
        refill(&ctx, &h, 0x2080).await;
        for line in [0x2000u64, 0x11000, 0x2040, 0x2080] {
            check(&ctx, h.dut.borrow().peek_line(line).is_some(),
                format!("setup line {line:#x} must be resident"));
        }

        // 1. Cancelled continuation (fast miss / fault / annul):
        // status 0/0 at C3, no demand, no PL2, no echo (3.3).
        let p = prologue(0, 1, 10, 1, 0x2000, 4);
        expect_status(&ctx, &h, &p, false, false);
        let mut cancel = continuation(&p, 0x2000, MEM_TYPE_CACHEABLE);
        cancel.pa_valid = false;
        paired_group(&ctx, &h, &[p], &[Some(cancel)]).await;
        wait_status(&ctx, &h, &p).await;
        check_status_cycle(&ctx, &h, &p);
        ctx.wait_cycles(6).await;
        check(&ctx, sh.resp_of((1, 1)).is_none(), "cancel must produce no echo (3.3)".into());
        check(&ctx, sh.pl2_load_log.borrow().is_empty(), "cancel must not reach PL2 (0.2)".into());
        sh.outcome("cancel");
        sh.prediction("none", "cancel_slow");

        // 2. NC continuation: no demand; LSQ owns the later
        // independent read, which still works on the legacy port.
        let p = prologue(0, 1, 11, 2, 0x5000, 4);
        expect_status(&ctx, &h, &p, false, false);
        paired_group(&ctx, &h, &[p], &[Some(continuation(&p, 0x5000, MEM_TYPE_NC))]).await;
        wait_status(&ctx, &h, &p).await;
        check_status_cycle(&ctx, &h, &p);
        ctx.wait_cycles(4).await;
        check(&ctx, sh.resp_of((1, 2)).is_none(), "NC continuation must produce no echo (3.3)".into());
        check(&ctx, sh.pl2_load_log.borrow().is_empty(), "NC continuation must not reach PL2".into());
        sh.outcome("nc_no_demand");
        sh.prediction("none", "cancel_slow");
        let mut nc_load = LoadToDCacheReq {
            space: 0,
            paddr: 0x5000, size: 4, idx: 900, memory_type: MEM_TYPE_NC, cflow_hint: 900,
            ..LoadToDCacheReq::default()
        };
        nc_load.is_frag1 = false;
        send(&ctx, h.load_seqr.clone(), nc_load).await;
        let sh2 = sh.clone();
        wait_until(&ctx, "legacy NC PL2 req", 100, move || !sh2.pl2_load_log.borrow().is_empty()).await;
        check(&ctx, !sh.pl2_load_log.borrow()[0].1.want_refill,
            "independent NC read forwards want_refill=0 (3.1)".into());
        send(&ctx, h.pl2_resp_seqr.clone(), L1DPL2LoadResp {
            space: 0,
            idx: 900, data: 0xCAFE, phys_addr: 0x5000, size: 4, cflow_hint: 900,
            ..L1DPL2LoadResp::default()
        }).await;
        let sh2 = sh.clone();
        wait_until(&ctx, "legacy NC resp", 100, move || {
            sh2.load_resp_log.borrow().iter().any(|r| r.idx == 900 && r.data == 0xCAFE)
        }).await;

        // 3. Cacheable miss: PL2 demand before the C3 status,
        // want_refill=1, one echo from the PL2 response (3.1/3.3).
        let p = prologue(0, 2, 12, 3, 0x4040, 4);
        expect_status(&ctx, &h, &p, false, false);
        expect_resp(&ctx, &h, &p, extract(&line_seed(0x4040), 0, 4));
        paired_group(&ctx, &h, &[p], &[Some(continuation(&p, 0x4040, MEM_TYPE_CACHEABLE))]).await;
        wait_status(&ctx, &h, &p).await;
        check_status_cycle(&ctx, &h, &p);
        {
            let c0 = sh.prologue_cycle((2, 3)).unwrap();
            let req = sh.pl2_load_log.borrow().iter()
                .find(|(_, r)| r.cflow_hint == 3).copied();
            check(&ctx, req.map(|(c, r)| c == c0 + 2 && r.want_refill && r.phys_addr == 0x4040)
                .unwrap_or(false),
                format!("miss demand must issue at C2 with want_refill, got {req:?} c0 {c0}"));
        }
        send(&ctx, h.pl2_resp_seqr.clone(), L1DPL2LoadResp {
            space: 0,
            idx: 12, data: extract(&line_seed(0x4040), 0, 4), phys_addr: 0x4040, size: 4,
            cflow_hint: 3, ..L1DPL2LoadResp::default()
        }).await;
        wait_resp(&ctx, &h, &p).await;
        sh.outcome("miss_pl2");
        sh.prediction("none", "miss_slow");
        refill(&ctx, &h, 0x4040).await;

        // 4. First hit on A: no prediction, recovery return at
        // C5, predictor trains (2.9/4.2).
        let p = prologue(0, 1, 13, 4, 0x2000, 4);
        expect_status(&ctx, &h, &p, true, false);
        expect_resp(&ctx, &h, &p, extract(&line_seed(0x2000), 0, 4));
        paired_group(&ctx, &h, &[p], &[Some(continuation(&p, 0x2000, MEM_TYPE_CACHEABLE))]).await;
        wait_status(&ctx, &h, &p).await;
        check_status_cycle(&ctx, &h, &p);
        wait_resp(&ctx, &h, &p).await;
        check_resp_cycle(&ctx, &h, &p, 5, true);
        sh.outcome("hit_recovery");
        sh.prediction("none", "hit_slow");

        // 5. Trained hit: correct prediction, fast return at C4.
        let p = prologue(0, 1, 14, 5, 0x2000, 4);
        expect_status(&ctx, &h, &p, true, true);
        expect_resp(&ctx, &h, &p, extract(&line_seed(0x2000), 0, 4));
        paired_group(&ctx, &h, &[p], &[Some(continuation(&p, 0x2000, MEM_TYPE_CACHEABLE))]).await;
        wait_status(&ctx, &h, &p).await;
        check_status_cycle(&ctx, &h, &p);
        wait_resp(&ctx, &h, &p).await;
        check_resp_cycle(&ctx, &h, &p, 4, true);
        sh.outcome("hit_fast");
        sh.prediction("correct", "hit_fast");

        check(&ctx, h.dut.borrow().peek_line(0x11000).is_some(),
            "A2 must be resident before remap step".into());
        // 6. Remap: same VA now translates to A2 (way 1). The
        // prediction (way 0) is wrong; the verified hit still
        // returns correct data by recovery and retrains (2.9).
        let p = prologue(0, 1, 15, 6, 0x2000, 4);
        expect_status(&ctx, &h, &p, true, false);
        expect_resp(&ctx, &h, &p, extract(&line_seed(0x11000), 0, 4));
        paired_group(&ctx, &h, &[p], &[Some(continuation(&p, 0x11000, MEM_TYPE_CACHEABLE))]).await;
        wait_status(&ctx, &h, &p).await;
        wait_resp(&ctx, &h, &p).await;
        check_resp_cycle(&ctx, &h, &p, 5, false);
        sh.outcome("wrong_pred");
        sh.prediction("wrong", "hit_slow");

        // 7. Both ways now carry the fingerprint: multiple match
        // selects no candidate (2.9).
        let p = prologue(0, 1, 16, 7, 0x2000, 4);
        expect_status(&ctx, &h, &p, true, false);
        expect_resp(&ctx, &h, &p, extract(&line_seed(0x11000), 0, 4));
        paired_group(&ctx, &h, &[p], &[Some(continuation(&p, 0x11000, MEM_TYPE_CACHEABLE))]).await;
        wait_status(&ctx, &h, &p).await;
        wait_resp(&ctx, &h, &p).await;
        sh.outcome("multi_match");
        sh.prediction("multi", "hit_slow");
        // Invalidating A clears way-0 prediction validity; the
        // way-1 candidate is unique again and returns fast.
        send(&ctx, h.ctrl_seqr.clone(), CacheCtrlCmd { space: 0, op: CBO_INVAL, line_addr: 0x2000, tag: 1 }).await;
        ctx.wait_cycles(4).await;
        let p = prologue(0, 1, 17, 8, 0x2000, 4);
        expect_status(&ctx, &h, &p, true, true);
        expect_resp(&ctx, &h, &p, extract(&line_seed(0x11000), 0, 4));
        paired_group(&ctx, &h, &[p], &[Some(continuation(&p, 0x11000, MEM_TYPE_CACHEABLE))]).await;
        wait_status(&ctx, &h, &p).await;
        wait_resp(&ctx, &h, &p).await;
        check_resp_cycle(&ctx, &h, &p, 4, true);
        sh.outcome("hit_fast");
        sh.prediction("correct", "hit_fast");
        refill(&ctx, &h, 0x2000).await;

        // 8. Bank conflict: train C and D (both way 0, sector 0,
        // same data bank in this geometry), then present both
        // lanes together; lane 0 wins the fast grant (4.2/3.8).
        for (lane, cflow, line) in [(1usize, 9usize, 0x2040u64), (2, 10, 0x2080)] {
            let p = prologue(lane, 1, 20 + cflow, cflow, line, 4);
            expect_status(&ctx, &h, &p, true, false);
            expect_resp(&ctx, &h, &p, extract(&line_seed(line), 0, 4));
            paired_group(&ctx, &h, &[p], &[Some(continuation(&p, line, MEM_TYPE_CACHEABLE))]).await;
            wait_resp(&ctx, &h, &p).await;
            sh.prediction("none", "hit_slow");
        }
        let p0 = prologue(0, 1, 31, 11, 0x2040, 4);
        let p1 = prologue(1, 2, 32, 12, 0x2080, 4);
        expect_status(&ctx, &h, &p0, true, true);
        expect_status(&ctx, &h, &p1, true, false);
        expect_resp(&ctx, &h, &p0, extract(&line_seed(0x2040), 0, 4));
        expect_resp(&ctx, &h, &p1, extract(&line_seed(0x2080), 0, 4));
        paired_group(&ctx, &h, &[p0, p1], &[
            Some(continuation(&p0, 0x2040, MEM_TYPE_CACHEABLE)),
            Some(continuation(&p1, 0x2080, MEM_TYPE_CACHEABLE)),
        ]).await;
        wait_resp(&ctx, &h, &p0).await;
        wait_resp(&ctx, &h, &p1).await;
        check_resp_cycle(&ctx, &h, &p0, 4, true);
        check_resp_cycle(&ctx, &h, &p1, 5, false);
        sh.outcome("hit_fast");
        sh.prediction("correct", "hit_fast");
        sh.outcome("bank_conflict");
        sh.prediction("correct", "hit_slow");

        // 9. Multi-sector mapped hit: correct prediction but no
        // fast return (4.2 single-sector rule); beat scatter (3.1).
        let mut p = prologue(0, 1, 33, 13, 0x2040, 16);
        p.use_bank_map = true;
        p.bank_map = bank_map(&[(0, 0), (1, 1)]);
        expect_status(&ctx, &h, &p, true, false);
        let mut beat = DCACHE_BEAT_ZERO;
        beat[0] = line_seed(0x2040)[0];
        beat[1] = line_seed(0x2040)[17];
        sh.resp_board.borrow_mut().write_expected(
            &ctx, (1, 13), (extract(&line_seed(0x2040), 0, 8), beat, 0, false, 0));
        paired_group(&ctx, &h, &[p], &[Some(continuation(&p, 0x2040, MEM_TYPE_CACHEABLE))]).await;
        wait_resp(&ctx, &h, &p).await;
        check_resp_cycle(&ctx, &h, &p, 5, false);
        sh.outcome("multi_sector");
        sh.prediction("correct", "hit_slow");

        // 10. Full Sbuffer coverage: data without a line hit;
        // coverage alone does not set `hit` (3.1).
        h.pl2_store_sink.borrow_mut().stall = true;
        send(&ctx, h.store_seqr.clone(), StoreToDCacheReq {
            space: 0,
            phys_addr: 0x3000, size: 4, data: 0xAABB_CCDD, cbo_type: CBO_NONE, idx: 800,
            memory_type: MEM_TYPE_CACHEABLE, ..StoreToDCacheReq::default()
        }).await;
        ctx.wait_cycles(3).await;
        let pl2_before = sh.pl2_load_log.borrow().len();
        let p = prologue(0, 1, 34, 14, 0x3000, 4);
        expect_status(&ctx, &h, &p, false, false);
        expect_resp(&ctx, &h, &p, 0xAABB_CCDD);
        paired_group(&ctx, &h, &[p], &[Some(continuation(&p, 0x3000, MEM_TYPE_CACHEABLE))]).await;
        wait_resp(&ctx, &h, &p).await;
        check(&ctx, sh.pl2_load_log.borrow().len() == pl2_before,
            "full Sbuffer coverage must not issue a PL2 load (3.1)".into());
        sh.outcome("sbuf_cover");
        sh.prediction("none", "miss_slow");
        h.pl2_store_sink.borrow_mut().stall = false;
        ctx.wait_cycles(6).await;

        // 11. Invalidation at C2 supersedes the verified hit:
        // status 0/0, demand repeats the lookup and misses to
        // PL2 (3.10 local retry).
        refill(&ctx, &h, 0x20C0).await;
        let p = prologue(0, 1, 35, 15, 0x20C0, 4);
        expect_status(&ctx, &h, &p, false, false);
        expect_resp(&ctx, &h, &p, extract(&line_seed(0x20C0), 0, 4));
        send_async(&ctx, h.prologue_seqr.clone(), p);
        ctx.wait_cycles(1).await;
        send_async(&ctx, h.cont_seqr.clone(), continuation(&p, 0x20C0, MEM_TYPE_CACHEABLE));
        ctx.wait_cycles(1).await;
        send_async(&ctx, h.ctrl_seqr.clone(), CacheCtrlCmd { space: 0, op: CBO_INVAL, line_addr: 0x20C0, tag: 2 });
        wait_status(&ctx, &h, &p).await;
        check_status_cycle(&ctx, &h, &p);
        let sh2 = sh.clone();
        wait_until(&ctx, "hazard retry PL2 req", 100, move || {
            sh2.pl2_load_log.borrow().iter().any(|(_, r)| r.cflow_hint == 15)
        }).await;
        send(&ctx, h.pl2_resp_seqr.clone(), L1DPL2LoadResp {
            space: 0,
            idx: 35, data: extract(&line_seed(0x20C0), 0, 4), phys_addr: 0x20C0, size: 4,
            cflow_hint: 15, ..L1DPL2LoadResp::default()
        }).await;
        wait_resp(&ctx, &h, &p).await;
        sh.outcome("hazard_retry");
        sh.prediction("none", "miss_slow");
        refill(&ctx, &h, 0x20C0).await;

        // 12. Invalidation after the status revokes the fast
        // return (1.3): no C4 data, demand retries to PL2.
        refill(&ctx, &h, 0x2100).await;
        let p = prologue(0, 1, 36, 16, 0x2100, 4);
        expect_status(&ctx, &h, &p, true, false);
        expect_resp(&ctx, &h, &p, extract(&line_seed(0x2100), 0, 4));
        paired_group(&ctx, &h, &[p], &[Some(continuation(&p, 0x2100, MEM_TYPE_CACHEABLE))]).await;
        wait_resp(&ctx, &h, &p).await;
        let p = prologue(0, 1, 37, 17, 0x2100, 4);
        expect_status(&ctx, &h, &p, true, true);
        expect_resp(&ctx, &h, &p, extract(&line_seed(0x2100), 0, 4));
        send_async(&ctx, h.prologue_seqr.clone(), p);
        ctx.wait_cycles(1).await;
        send_async(&ctx, h.cont_seqr.clone(), continuation(&p, 0x2100, MEM_TYPE_CACHEABLE));
        ctx.wait_cycles(3).await;
        send_async(&ctx, h.ctrl_seqr.clone(), CacheCtrlCmd { space: 0, op: CBO_INVAL, line_addr: 0x2100, tag: 3 });
        wait_status(&ctx, &h, &p).await;
        check_status_cycle(&ctx, &h, &p);
        let sh2 = sh.clone();
        wait_until(&ctx, "late inval PL2 req", 100, move || {
            sh2.pl2_load_log.borrow().iter().any(|(_, r)| r.cflow_hint == 17)
        }).await;
        check(&ctx, sh.resp_of((1, 17)).is_none(),
            "revoked fast return must not present stale data (1.3/3.10)".into());
        send(&ctx, h.pl2_resp_seqr.clone(), L1DPL2LoadResp {
            space: 0,
            idx: 37, data: extract(&line_seed(0x2100), 0, 4), phys_addr: 0x2100, size: 4,
            cflow_hint: 17, ..L1DPL2LoadResp::default()
        }).await;
        wait_resp(&ctx, &h, &p).await;
        check_resp_cycle(&ctx, &h, &p, 5, false);
        sh.outcome("late_inval");
        sh.prediction("correct", "hit_fast");
        refill(&ctx, &h, 0x2100).await;

        // 13. A late continuation for a cancelled key cannot
        // consume the next prologue's slot (ADR-0005).
        let p = prologue(0, 1, 38, 18, 0x2040, 4);
        expect_status(&ctx, &h, &p, false, false);
        let mut cancel = continuation(&p, 0x2040, MEM_TYPE_CACHEABLE);
        cancel.pa_valid = false;
        paired_group(&ctx, &h, &[p], &[Some(cancel)]).await;
        wait_status(&ctx, &h, &p).await;
        let p2 = prologue(0, 1, 39, 19, 0x2040, 4);
        expect_status(&ctx, &h, &p2, false, false);
        let late = continuation(&p, 0x2040, MEM_TYPE_CACHEABLE);
        paired_group(&ctx, &h, &[p2], &[Some(late)]).await;
        wait_status(&ctx, &h, &p2).await;
        ctx.wait_cycles(5).await;
        check(&ctx, sh.resp_of((1, 19)).is_none(),
            "key-mismatched continuation must not create a demand".into());
        sh.outcome("late_cont_drop");
        sh.prediction("none", "cancel_slow");
        let p = prologue(0, 1, 40, 20, 0x2040, 4);
        expect_status(&ctx, &h, &p, true, true);
        expect_resp(&ctx, &h, &p, extract(&line_seed(0x2040), 0, 4));
        paired_group(&ctx, &h, &[p], &[Some(continuation(&p, 0x2040, MEM_TYPE_CACHEABLE))]).await;
        wait_resp(&ctx, &h, &p).await;

        // 14. Pool-full refusal: 12 live miss demands fill the
        // response pool; the 13th prologue is refused with no
        // status until an echo frees a reservation (3.3/0.3).
        let mut misses = Vec::new();
        for g in 0..4usize {
            let mut pros = Vec::new();
            let mut conts = Vec::new();
            for lane in 0..3usize {
                let n = g * 3 + lane;
                let line = 0x6000 + (n as u64) * 0x400;
                let p = prologue(lane, 1, 100 + n, 100 + n, line, 4);
                expect_status(&ctx, &h, &p, false, false);
                expect_resp(&ctx, &h, &p, extract(&line_seed(line), 0, 4));
                pros.push(p);
                conts.push(Some(continuation(&p, line, MEM_TYPE_CACHEABLE)));
                misses.push((p, line));
            }
            paired_group(&ctx, &h, &pros, &conts).await;
        }
        for (p, _) in &misses {
            wait_status(&ctx, &h, p).await;
        }
        ctx.wait_cycles(3).await;
        let p = prologue(0, 1, 200, 200, 0x7000, 4);
        expect_status(&ctx, &h, &p, false, false);
        let done = send_async(&ctx, h.prologue_seqr.clone(), p);
        ctx.wait_cycles(8).await;
        check(&ctx, !done.get(), "pool-full prologue must be refused (3.3)".into());
        check(&ctx, sh.status_of((1, 200)).is_none(),
            "refusal creates no status obligation (0.3)".into());
        // Free one reservation with a PL2 response.
        let (mp, mline) = misses[0];
        send(&ctx, h.pl2_resp_seqr.clone(), L1DPL2LoadResp {
            space: 0,
            idx: mp.idx, data: extract(&line_seed(mline), 0, 4), phys_addr: mline, size: 4,
            cflow_hint: mp.cflow_hint, ..L1DPL2LoadResp::default()
        }).await;
        wait_resp(&ctx, &h, &mp).await;
        while !done.get() {
            ctx.next_cycle().await;
        }
        let mut cancel = continuation(&p, 0x7000, MEM_TYPE_CACHEABLE);
        cancel.pa_valid = false;
        send_async(&ctx, h.cont_seqr.clone(), cancel);
        wait_status(&ctx, &h, &p).await;
        sh.outcome("refusal");
        sh.prediction("none", "cancel_slow");
        for (mp, mline) in misses.iter().skip(1) {
            send(&ctx, h.pl2_resp_seqr.clone(), L1DPL2LoadResp {
                space: 0,
                idx: mp.idx, data: extract(&line_seed(*mline), 0, 4), phys_addr: *mline,
                size: 4, cflow_hint: mp.cflow_hint, ..L1DPL2LoadResp::default()
            }).await;
        }
        for (mp, _) in misses.iter().skip(1) {
            wait_resp(&ctx, &h, mp).await;
        }
        ctx.wait_cycles(4).await;

        // 15. Stalled return lane: the fast result is held with
        // stable payload and blocks a new fast grant on the lane
        // (3.8); both echoes arrive exactly once after release.
        h.paired_resp_sink.borrow_mut().stall = true;
        let p = prologue(0, 1, 300, 300, 0x2040, 4);
        expect_status(&ctx, &h, &p, true, true);
        expect_resp(&ctx, &h, &p, extract(&line_seed(0x2040), 0, 4));
        paired_group(&ctx, &h, &[p], &[Some(continuation(&p, 0x2040, MEM_TYPE_CACHEABLE))]).await;
        wait_status(&ctx, &h, &p).await;
        ctx.wait_cycles(4).await;
        check(&ctx, sh.resp_of((1, 300)).is_none(), "stalled sink must hold the echo".into());
        let p2 = prologue(0, 1, 301, 301, 0x2040, 4);
        expect_status(&ctx, &h, &p2, true, false);
        expect_resp(&ctx, &h, &p2, extract(&line_seed(0x2040), 0, 4));
        paired_group(&ctx, &h, &[p2], &[Some(continuation(&p2, 0x2040, MEM_TYPE_CACHEABLE))]).await;
        wait_status(&ctx, &h, &p2).await;
        h.paired_resp_sink.borrow_mut().stall = false;
        wait_resp(&ctx, &h, &p).await;
        wait_resp(&ctx, &h, &p2).await;
        sh.outcome("stalled_resp");
        sh.prediction("correct", "hit_fast");
        sh.prediction("correct", "hit_slow");

        // 16. Three consecutive groups on one lane, miss between
        // hits (ADR-0005 acceptance): statuses in order at +3.
        let pa = prologue(0, 1, 400, 400, 0x2040, 4);
        let pb = prologue(0, 1, 401, 401, 0x4400, 4);
        let pc = prologue(0, 1, 402, 402, 0x2040, 4);
        expect_status(&ctx, &h, &pa, true, true);
        expect_status(&ctx, &h, &pb, false, false);
        expect_status(&ctx, &h, &pc, true, false);
        expect_resp(&ctx, &h, &pa, extract(&line_seed(0x2040), 0, 4));
        expect_resp(&ctx, &h, &pb, extract(&line_seed(0x4400), 0, 4));
        expect_resp(&ctx, &h, &pc, extract(&line_seed(0x2040), 0, 4));
        send_async(&ctx, h.prologue_seqr.clone(), pa);
        ctx.wait_cycles(1).await;
        send_async(&ctx, h.cont_seqr.clone(), continuation(&pa, 0x2040, MEM_TYPE_CACHEABLE));
        send_async(&ctx, h.prologue_seqr.clone(), pb);
        ctx.wait_cycles(1).await;
        send_async(&ctx, h.cont_seqr.clone(), continuation(&pb, 0x4400, MEM_TYPE_CACHEABLE));
        send_async(&ctx, h.prologue_seqr.clone(), pc);
        ctx.wait_cycles(1).await;
        send_async(&ctx, h.cont_seqr.clone(), continuation(&pc, 0x2040, MEM_TYPE_CACHEABLE));
        wait_status(&ctx, &h, &pa).await;
        wait_status(&ctx, &h, &pb).await;
        wait_status(&ctx, &h, &pc).await;
        check_status_cycle(&ctx, &h, &pa);
        check_status_cycle(&ctx, &h, &pb);
        check_status_cycle(&ctx, &h, &pc);
        wait_resp(&ctx, &h, &pa).await;
        check_resp_cycle(&ctx, &h, &pa, 4, true);
        wait_resp(&ctx, &h, &pc).await;
        check_resp_cycle(&ctx, &h, &pc, 5, false);
        sh.outcome("pipeline_group");
        sh.prediction("correct", "hit_fast");
        sh.outcome("miss_pl2");
        sh.prediction("none", "miss_slow");
        send(&ctx, h.pl2_resp_seqr.clone(), L1DPL2LoadResp {
            space: 0,
            idx: 401, data: extract(&line_seed(0x4400), 0, 4), phys_addr: 0x4400, size: 4,
            cflow_hint: 401, ..L1DPL2LoadResp::default()
        }).await;
        wait_resp(&ctx, &h, &pb).await;
        sh.outcome("pipeline_group");
        sh.prediction("correct", "hit_fast");

        // 17. Cross-closure residue: correct/wrong/multi
        // prediction against miss and cancel status classes.
        // Correct prediction, line invalidated before prologue.
        send(&ctx, h.ctrl_seqr.clone(), CacheCtrlCmd { space: 0, op: CBO_INVAL, line_addr: 0x2040, tag: 4 }).await;
        ctx.wait_cycles(4).await;
        let p = prologue(0, 1, 403, 403, 0x2040, 4);
        expect_status(&ctx, &h, &p, false, false);
        expect_resp(&ctx, &h, &p, extract(&line_seed(0x2040), 0, 4));
        paired_group(&ctx, &h, &[p], &[Some(continuation(&p, 0x2040, MEM_TYPE_CACHEABLE))]).await;
        wait_status(&ctx, &h, &p).await;
        send(&ctx, h.pl2_resp_seqr.clone(), L1DPL2LoadResp {
            space: 0,
            idx: 403, data: extract(&line_seed(0x2040), 0, 4), phys_addr: 0x2040, size: 4,
            cflow_hint: 403, ..L1DPL2LoadResp::default()
        }).await;
        wait_resp(&ctx, &h, &p).await;
        sh.prediction("correct", "miss_slow");
        refill(&ctx, &h, 0x2040).await;
        // Correct prediction, cancelled slot.
        let p = prologue(0, 1, 404, 404, 0x2040, 4);
        expect_status(&ctx, &h, &p, false, false);
        let mut cancel = continuation(&p, 0x2040, MEM_TYPE_CACHEABLE);
        cancel.pa_valid = false;
        paired_group(&ctx, &h, &[p], &[Some(cancel)]).await;
        wait_status(&ctx, &h, &p).await;
        sh.prediction("correct", "cancel_slow");
        // Wrong prediction (VA 0x2000 predicts way 1), miss line.
        let p = prologue(0, 1, 405, 405, 0x2000, 4);
        expect_status(&ctx, &h, &p, false, false);
        expect_resp(&ctx, &h, &p, extract(&line_seed(0x12000), 0, 4));
        paired_group(&ctx, &h, &[p], &[Some(continuation(&p, 0x12000, MEM_TYPE_CACHEABLE))]).await;
        wait_status(&ctx, &h, &p).await;
        send(&ctx, h.pl2_resp_seqr.clone(), L1DPL2LoadResp {
            space: 0,
            idx: 405, data: extract(&line_seed(0x12000), 0, 4), phys_addr: 0x12000, size: 4,
            cflow_hint: 405, ..L1DPL2LoadResp::default()
        }).await;
        wait_resp(&ctx, &h, &p).await;
        sh.prediction("wrong", "miss_slow");
        // Wrong prediction, cancelled slot.
        let p = prologue(0, 1, 406, 406, 0x2000, 4);
        expect_status(&ctx, &h, &p, false, false);
        let mut cancel = continuation(&p, 0x11000, MEM_TYPE_CACHEABLE);
        cancel.pa_valid = false;
        paired_group(&ctx, &h, &[p], &[Some(cancel)]).await;
        wait_status(&ctx, &h, &p).await;
        sh.prediction("wrong", "cancel_slow");
        // Rebuild multi-match: hit A (way 0) retrains its way.
        let p = prologue(0, 1, 407, 407, 0x2000, 4);
        expect_status(&ctx, &h, &p, true, false);
        expect_resp(&ctx, &h, &p, extract(&line_seed(0x2000), 0, 4));
        paired_group(&ctx, &h, &[p], &[Some(continuation(&p, 0x2000, MEM_TYPE_CACHEABLE))]).await;
        wait_resp(&ctx, &h, &p).await;
        sh.prediction("wrong", "hit_slow");
        // Multi-match, miss and cancel classes.
        let p = prologue(0, 1, 408, 408, 0x2000, 4);
        expect_status(&ctx, &h, &p, false, false);
        expect_resp(&ctx, &h, &p, extract(&line_seed(0x12000), 0, 4));
        paired_group(&ctx, &h, &[p], &[Some(continuation(&p, 0x12000, MEM_TYPE_CACHEABLE))]).await;
        wait_status(&ctx, &h, &p).await;
        send(&ctx, h.pl2_resp_seqr.clone(), L1DPL2LoadResp {
            space: 0,
            idx: 408, data: extract(&line_seed(0x12000), 0, 4), phys_addr: 0x12000, size: 4,
            cflow_hint: 408, ..L1DPL2LoadResp::default()
        }).await;
        wait_resp(&ctx, &h, &p).await;
        sh.prediction("multi", "miss_slow");
        let p = prologue(0, 1, 409, 409, 0x2000, 4);
        expect_status(&ctx, &h, &p, false, false);
        let mut cancel = continuation(&p, 0x2000, MEM_TYPE_CACHEABLE);
        cancel.pa_valid = false;
        paired_group(&ctx, &h, &[p], &[Some(cancel)]).await;
        wait_status(&ctx, &h, &p).await;
        sh.prediction("multi", "cancel_slow");

        // 18. PL2 fault echo: fault relayed, no usable data,
        // status already reported the miss (1.6/3.5).
        let p = prologue(0, 1, 410, 410, 0x4800, 4);
        expect_status(&ctx, &h, &p, false, false);
        sh.resp_board.borrow_mut().write_expected(
            &ctx, (1, 410), (0, DCACHE_BEAT_ZERO, 7, false, 0));
        paired_group(&ctx, &h, &[p], &[Some(continuation(&p, 0x4800, MEM_TYPE_CACHEABLE))]).await;
        wait_status(&ctx, &h, &p).await;
        send(&ctx, h.pl2_resp_seqr.clone(), L1DPL2LoadResp {
            space: 0,
            idx: 410, data: 0xDEAD, fault: 7, phys_addr: 0x4800, size: 4,
            cflow_hint: 410, ..L1DPL2LoadResp::default()
        }).await;
        wait_resp(&ctx, &h, &p).await;
        sh.outcome("miss_pl2");
        sh.prediction("none", "miss_slow");

        // 19. Staged-fill hit: refill push and continuation in
        // the same cycle; status reports the verified hit, the
        // return is recovery (staged data is not a RAM bank read).
        let p = prologue(0, 1, 411, 411, 0x2140, 4);
        expect_status(&ctx, &h, &p, true, false);
        expect_resp(&ctx, &h, &p, extract(&line_seed(0x2140), 0, 4));
        send_async(&ctx, h.prologue_seqr.clone(), p);
        ctx.wait_cycles(1).await;
        send_async(&ctx, h.refill_seqr.clone(),
            PL2RefillPush { space: 0, line_addr: 0x2140, line_data: line_seed(0x2140) });
        send_async(&ctx, h.cont_seqr.clone(), continuation(&p, 0x2140, MEM_TYPE_CACHEABLE));
        wait_status(&ctx, &h, &p).await;
        wait_resp(&ctx, &h, &p).await;
        sh.outcome("hit_recovery");
        sh.prediction("none", "hit_slow");

        // 20. Partial Sbuffer overlay on a resident hit (3.9
        // rank 2 over rank 3); hit stays set.
        h.pl2_store_sink.borrow_mut().stall = true;
        send(&ctx, h.store_seqr.clone(), StoreToDCacheReq {
            space: 0,
            phys_addr: 0x2040, size: 2, data: 0xBEEF, cbo_type: CBO_NONE, idx: 801,
            memory_type: MEM_TYPE_CACHEABLE, ..StoreToDCacheReq::default()
        }).await;
        ctx.wait_cycles(3).await;
        let p = prologue(0, 1, 412, 412, 0x2040, 4);
        expect_status(&ctx, &h, &p, true, false);
        let expect_data = (extract(&line_seed(0x2040), 0, 4) & 0xFFFF_0000) | 0xBEEF;
        expect_resp(&ctx, &h, &p, expect_data);
        paired_group(&ctx, &h, &[p], &[Some(continuation(&p, 0x2040, MEM_TYPE_CACHEABLE))]).await;
        wait_resp(&ctx, &h, &p).await;
        check_resp_cycle(&ctx, &h, &p, 5, false);
        sh.outcome("hit_recovery");
        sh.prediction("none", "hit_slow");
        h.pl2_store_sink.borrow_mut().stall = false;
        ctx.wait_cycles(6).await;

        // 21. Same cflow_hint on two tids in one group: the
        // (tid, cflow_hint) key keeps statuses/echoes apart (0.3).
        let p0 = prologue(0, 1, 500, 500, 0x2040, 4);
        let p1 = prologue(1, 2, 501, 500, 0x2080, 4);
        expect_status(&ctx, &h, &p0, true, true);
        expect_status(&ctx, &h, &p1, true, false);
        // C carries the drained 0xBEEF overlay from step 20.
        expect_resp(&ctx, &h, &p0, (extract(&line_seed(0x2040), 0, 4) & 0xFFFF_0000) | 0xBEEF);
        expect_resp(&ctx, &h, &p1, extract(&line_seed(0x2080), 0, 4));
        paired_group(&ctx, &h, &[p0, p1], &[
            Some(continuation(&p0, 0x2040, MEM_TYPE_CACHEABLE)),
            Some(continuation(&p1, 0x2080, MEM_TYPE_CACHEABLE)),
        ]).await;
        wait_resp(&ctx, &h, &p0).await;
        wait_resp(&ctx, &h, &p1).await;
        sh.outcome("bank_conflict");
        sh.prediction("correct", "hit_slow");
        ctx.wait_cycles(6).await;
    })
}

// ---------------------------------------------------------------- random
fn random_paired(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let sh = h.shared.clone();
        let mut rng = ctx.rng("l1d_paired");
        let groups = ctx.knob_u64("paired_groups", 60);
        ctx.wait_cycles(2).await;
        // Reference model: resident line set. Lines are one per
        // set in sets 0..8 plus same-set aliases in sets 8..16
        // space; assoc 2 keeps both resident once filled.
        let pool: Vec<u64> = (0..16u64).map(|i| 0x2000 + i * 0x40).collect();
        let mut resident: HashSet<u64> = HashSet::new();
        for line in pool.iter().take(8) {
            refill(&ctx, &h, *line).await;
            resident.insert(*line);
        }
        let mut cflow = 1000usize;
        for _ in 0..groups {
            let lanes = 1 + rng.range_u64(0, 2) as usize;
            let mut pros = Vec::new();
            let mut conts = Vec::new();
            let mut demands: Vec<(PairedLoadPrologue, u64, bool)> = Vec::new();
            for lane in 0..lanes {
                cflow += 1;
                let line = *rng.pick(&pool);
                let off = (rng.range_u64(0, 7) * 8) as u64;
                let size = [1u8, 2, 4, 8][rng.range_u64(0, 3) as usize];
                let tid = rng.range_u64(0, 1) as usize;
                let mut p = prologue(lane, tid, cflow, cflow, line + off, size);
                p.is_frag1 = rng.bool_pct(25);
                let choice = rng.dist(&[(62u64, 0u64), (14, 1), (12, 2), (12, 3)]);
                // 0 cacheable, 1 cancel, 2 NC, 3 cacheable alias VA
                let (cont, hit, demand) = match choice {
                    1 => {
                        let mut c = continuation(&p, line + off, MEM_TYPE_CACHEABLE);
                        c.pa_valid = false;
                        (Some(c), false, false)
                    }
                    2 => (Some(continuation(&p, line + off, MEM_TYPE_NC)), false, false),
                    _ => {
                        if choice == 3 {
                            // Synonym VA: same set/page offset,
                            // different VPN fingerprint space.
                            p.vaddr = line + off + 0x10_0000;
                        }
                        (Some(continuation(&p, line + off, MEM_TYPE_CACHEABLE)),
                         resident.contains(&line), true)
                    }
                };
                // data_on_time is not modelled (prediction state);
                // the monitor illegal bin checks it implies hit,
                // and directed tests pin the exact schedule. The
                // scoreboard therefore keys on hit/lane/idx only
                // via a status expectation read back below.
                pros.push(p);
                conts.push(cont);
                demands.push((p, line, demand));
                let _ = hit;
            }
            paired_group(&ctx, &h, &pros, &conts).await;
            for (p, line, demand) in &demands {
                wait_status(&ctx, &h, p).await;
                check_status_cycle(&ctx, &h, p);
                let (_, st) = sh.status_of((p.tid, p.cflow_hint)).unwrap();
                let expect_hit = *demand && resident.contains(line);
                check(&ctx, st.hit == expect_hit, format!(
                    "random status hit {} != model {} line {:#x} cflow {}",
                    st.hit, expect_hit, line, p.cflow_hint));
                check(&ctx, st.lane == p.lane && st.idx == p.idx && st.is_frag1 == p.is_frag1,
                    "random status routing fields".into());
                // Scoreboard expectation with modelled hit and the
                // observed data_on_time (prediction not modelled).
                sh.status_board.borrow_mut().write_expected(
                    &ctx, (p.tid, p.cflow_hint),
                    (expect_hit, st.data_on_time, p.lane, p.idx, p.is_frag1));
                if *demand {
                    sh.resp_board.borrow_mut().write_expected(
                        &ctx,
                        (p.tid, p.cflow_hint),
                        (extract(&line_seed(*line), (p.vaddr & 63) as usize, p.size as usize),
                         DCACHE_BEAT_ZERO, 0, false, p.lane),
                    );
                    if !resident.contains(line) {
                        // Service the PL2 miss; refill installs it.
                        let sh2 = sh.clone();
                        let cf = p.cflow_hint;
                        wait_until(&ctx, "random PL2 req", 100, move || {
                            sh2.pl2_load_log.borrow().iter().any(|(_, r)| r.cflow_hint == cf)
                        }).await;
                        send(&ctx, h.pl2_resp_seqr.clone(), L1DPL2LoadResp {
                            space: 0,
                            idx: p.idx,
                            is_frag1: p.is_frag1,
                            data: extract(&line_seed(*line), (p.vaddr & 63) as usize, p.size as usize),
                            phys_addr: line + (p.vaddr & 63),
                            size: p.size,
                            cflow_hint: p.cflow_hint,
                            ..L1DPL2LoadResp::default()
                        }).await;
                    }
                }
            }
            for (p, line, demand) in &demands {
                if *demand {
                    wait_resp(&ctx, &h, p).await;
                    if !resident.contains(line) {
                        refill(&ctx, &h, *line).await;
                        resident.insert(*line);
                    }
                }
            }
            ctx.wait_cycles(2).await;
        }
    })
}

// ---------------------------------------------------------------- tests
#[test]
fn uvm_paired_directed_closure() {
    let (result, _s) = run_scenario("l1d_paired_directed", 1, directed);
    assert!(result.passed, "{}", result.report);
}

#[test]
fn uvm_paired_random_sweep() {
    let regression = run_regression("l1d_paired_random", &seed_range(1, 6), |seed| {
        run_scenario("l1d_paired_random", seed, random_paired).0
    });
    assert!(regression.passed(), "{}", regression.summary());
}

// ---------------------------------------------------------------- default geometry
// Spec 7 production defaults (Q5 ruling): 64 sets x 8 ways
// (32 KiB), R=3, ResponseBufferDepth=16, NumSbufLines=16. Bare
// Sim tick control pins the C0-C4 schedule at default geometry,
// including the XOR-swizzled bank mapping path.
#[test]
fn paired_default_geometry_fast_hit() {
    type DefaultDut = L1DCacheCL<64, 8, 3, 16, 16>;
    let mut sim = Sim::new();
    let dut = sim.add_named("l1d", DefaultDut::construct());
    let snoop_ack_sink = sim.add_named("snoop_ack_sink", SnoopAckSinkCL::construct());
    bind_l1d_snoop_ack_sink(&dut, &snoop_ack_sink);
    let s1 = sim.add_named("s1", LoadRespSink::construct());
    let s2 = sim.add_named("s2", StoreRespSink::construct());
    let s4 = sim.add_named("s4", Pl2LoadSink::construct());
    let s5 = sim.add_named("s5", Pl2StoreSink::construct());
    let s6 = sim.add_named("s6", AckSink::construct());
    let s7 = sim.add_named("s7", EvictSink::construct());
    let s8 = sim.add_named("s8", StatusSink::construct());
    let s9 = sim.add_named("s9", PairedRespSink::construct());
    let spec_sink = sim.add_named("spec_sink", SpecLookupSinkCL::construct());
    {
        let mut d = dut.borrow_mut();
        bind(&mut d.lsq_dcache_load_resp, &s1, LoadRespSink::recv_ref());
        bind(&mut d.lsq_dcache_store_resp, &s2, StoreRespSink::recv_ref());
        bind(&mut d.l1d_pl2_load_req, &s4, Pl2LoadSink::recv_ref());
        bind(&mut d.l1d_pl2_store_req, &s5, Pl2StoreSink::recv_ref());
        bind(&mut d.cache_ctrl_ack, &s6, AckSink::recv_ref());
        bind(&mut d.evict_notify, &s7, EvictSink::recv_ref());
        bind(&mut d.lsq_dcache_paired_status, &s8, StatusSink::recv_ref());
        bind(&mut d.lsq_dcache_paired_load_resp, &s9, PairedRespSink::recv_ref());
        bind(&mut d.pl2_lookup, &spec_sink, SpecLookupSinkCL::pl2_lookup_in_ref());
        bind(&mut d.pl2_resolve, &spec_sink, SpecLookupSinkCL::pl2_resolve_in_ref());
    }
    let status_tap = sim.tap(&dut.borrow().lsq_dcache_paired_status.clone(), "status");
    let resp_tap = sim.tap(&dut.borrow().lsq_dcache_paired_load_resp.clone(), "resp");
    macro_rules! ext {
        ($req:ty, $callee:ident) => {{
            let mut caller = Caller::<$req, ()>::unbound();
            bind(&mut caller, &dut, DefaultDut::$callee());
            sim.declare_external(&caller);
            caller
        }};
    }
    let refill_in = ext!(PL2RefillPush, pl2_refill_push_ref);
    let pro_in = ext!(PairedLoadPrologue, lsq_dcache_paired_prologue_ref);
    let cont_in = ext!(PairedLoadContinuation, lsq_dcache_paired_continuation_ref);
    sim.elaborate().expect("elaborate default-geometry paired env");
    sim.tick_with(|| {
        refill_in.call(PL2RefillPush { space: 0, line_addr: 0x1_0000, line_data: line_seed(0x1_0000) })
    });
    for _ in 0..3 {
        sim.tick();
    }
    // First paired hit trains; second returns fast. Tick index
    // relative to the prologue tick: cont +1, status +3, fast
    // resp +4, recovery resp +5.
    for (cflow, expect_fast) in [(1usize, false), (2, true)] {
        let p = prologue(0, 0, cflow, cflow, 0x1_0000, 8);
        sim.tick_with(|| pro_in.call(p));
        sim.tick_with(|| cont_in.call(continuation(&p, 0x1_0000, MEM_TYPE_CACHEABLE)));
        let mut status_at = None;
        let mut resp_at = None;
        for dt in 2..=7u64 {
            sim.tick();
            if status_at.is_none() {
                if let Some(ev) = status_tap.try_recv() {
                    assert!(ev.args.hit, "default geometry status hit");
                    assert_eq!(ev.args.data_on_time, expect_fast);
                    status_at = Some(dt);
                }
            }
            if resp_at.is_none() {
                if let Some(ev) = resp_tap.try_recv() {
                    assert_eq!(ev.args.data, extract(&line_seed(0x1_0000), 0, 8));
                    resp_at = Some(dt);
                }
            }
        }
        assert_eq!(status_at, Some(3), "status at C3 (spec 4.2)");
        assert_eq!(resp_at, Some(if expect_fast { 4 } else { 5 }), "resp schedule (spec 4.2)");
    }
    // Reset clears line and prediction validity (6.3): the same
    // paired access now misses with no fast return.
    sim.tick_reset();
    for _ in 0..3 {
        sim.tick();
    }
    while status_tap.try_recv().is_some() {}
    while resp_tap.try_recv().is_some() {}
    let p = prologue(0, 0, 3, 3, 0x1_0000, 8);
    sim.tick_with(|| pro_in.call(p));
    sim.tick_with(|| cont_in.call(continuation(&p, 0x1_0000, MEM_TYPE_CACHEABLE)));
    let mut status = None;
    for _ in 0..6 {
        sim.tick();
        if status.is_none() {
            status = status_tap.try_recv().map(|e| e.args);
        }
    }
    let status = status.expect("status after reset");
    assert!(!status.hit && !status.data_on_time, "reset must clear residency/prediction");
    assert!(resp_tap.try_recv().is_none(), "miss after reset owes PL2, no local echo");
}
