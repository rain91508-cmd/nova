//! Block-level tests for DTLBProbe, converted from
//! `o3-block-tests/DTLBProbe/test_dtlb_probe_cl.py`.

use nova::cl::dtlb_probe::{
    max_tags_for, DTLBProbe, DtlbProbeResult, DtlbReq, DtlbResp, TranslateReq,
    DTLB_PROBE_RESULT_EMPTY,
};
use nova::cl::params::{DCACHE_READ_PORTS, DTLB_PORTS, LQ_SIZE, SQ_SIZE};
use nova::cl::types::{
    FaultInfo, VAProbeCancel, VAProbePA, VAProbeReq, VAProbeResp, VMContext, FAULT_NONE,
    VM_CONTEXT_M_BARE,
};
use ratchet::{
    bind, cl_component, cl_impl, Caller, CompHandle, ExternalId, PendingBatch, Sim,
};

// ---- Testbench responder/sink components (unmarked CL) ----

#[cl_component]
struct VmCtxStub {
    #[state(default = VM_CONTEXT_M_BARE)]
    pub ctx: VMContext,
}

impl VmCtxStub {
    fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl VmCtxStub {
    #[callee]
    pub fn read_vm_context(&self, _tid: usize) -> VMContext {
        self.ctx
    }
}

#[cl_component]
struct DtlbReqSink {
    #[pending(vis = bypass)]
    in_batch: PendingBatch<DtlbReq, 16>,
    #[state(default = 0)]
    pub count: usize,
    #[state(default = [0; 32])]
    pub tags: [usize; 32],
}

impl DtlbReqSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl DtlbReqSink {
    #[callee(vis = bypass)]
    pub fn recv(&mut self, req: DtlbReq) {
        self.in_batch.push(req);
    }

    #[commit]
    pub fn commit(&mut self) {
        for r in self.in_batch.drain() {
            if self.count < 32 {
                self.tags[self.count] = r.tag;
                self.count += 1;
            }
        }
    }
}

#[cl_component]
struct ProbeReqSink {
    #[pending(vis = bypass)]
    in_batch: PendingBatch<VAProbeReq, 16>,
    #[state(default = 0)]
    pub count: usize,
    #[state(default = [0; 32])]
    pub tags: [usize; 32],
}

impl ProbeReqSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl ProbeReqSink {
    #[callee(vis = bypass)]
    pub fn recv(&mut self, req: VAProbeReq) {
        self.in_batch.push(req);
    }

    #[commit]
    pub fn commit(&mut self) {
        for r in self.in_batch.drain() {
            if self.count < 32 {
                self.tags[self.count] = r.tag;
                self.count += 1;
            }
        }
    }
}

#[cl_component]
struct ProbePaSink {
    #[pending(vis = bypass)]
    in_batch: PendingBatch<VAProbePA, 16>,
    #[state(default = 0)]
    pub count: usize,
    #[state(default = [0; 32])]
    pub tags: [usize; 32],
    #[state(default = [0; 32])]
    pub paddrs: [u64; 32],
}

impl ProbePaSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl ProbePaSink {
    #[callee(vis = bypass)]
    pub fn recv(&mut self, req: VAProbePA) {
        self.in_batch.push(req);
    }

    #[commit]
    pub fn commit(&mut self) {
        for r in self.in_batch.drain() {
            if self.count < 32 {
                self.tags[self.count] = r.tag;
                self.paddrs[self.count] = r.paddr;
                self.count += 1;
            }
        }
    }
}

#[cl_component]
struct ProbeCancelSink {
    #[pending(vis = bypass)]
    in_batch: PendingBatch<VAProbeCancel, 16>,
    #[state(default = 0)]
    pub count: usize,
    #[state(default = [0; 32])]
    pub tags: [usize; 32],
}

impl ProbeCancelSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl ProbeCancelSink {
    #[callee(vis = bypass)]
    pub fn recv(&mut self, req: VAProbeCancel) {
        self.in_batch.push(req);
    }

    #[commit]
    pub fn commit(&mut self) {
        for r in self.in_batch.drain() {
            if self.count < 32 {
                self.tags[self.count] = r.tag;
                self.count += 1;
            }
        }
    }
}

#[cl_component]
struct ResultSink {
    #[pending(vis = bypass)]
    in_batch: PendingBatch<DtlbProbeResult, 16>,
    #[state(default = 0)]
    pub count: usize,
    #[state(default = [DTLB_PROBE_RESULT_EMPTY; 32])]
    pub results: [DtlbProbeResult; 32],
}

impl ResultSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl ResultSink {
    #[callee(vis = bypass)]
    pub fn recv(&mut self, res: DtlbProbeResult) {
        self.in_batch.push(res);
    }

    #[commit]
    pub fn commit(&mut self) {
        for r in self.in_batch.drain() {
            if self.count < 32 {
                self.results[self.count] = r;
                self.count += 1;
            }
        }
    }
}

#[derive(Clone)]
struct Io {
    translate_req: Caller<TranslateReq, ()>,
    dtlb_resp: Caller<DtlbResp, ()>,
    l1_resp: Caller<VAProbeResp, ()>,
    epoch_bump: Caller<usize, ()>,
}

struct Harness<const MAX_TAGS: usize, const NUM_THREADS: usize, const PORTS: usize = 1> {
    sim: Sim,
    dut: CompHandle<DTLBProbe<MAX_TAGS, NUM_THREADS, PORTS, DCACHE_READ_PORTS, 32>>,
    _dtlb_sink: CompHandle<DtlbReqSink>,
    _probe_req_sink: CompHandle<ProbeReqSink>,
    pa_sink: CompHandle<ProbePaSink>,
    cancel_sink: CompHandle<ProbeCancelSink>,
    result_sink: CompHandle<ResultSink>,
    io: Io,
    _exts: Vec<ExternalId>,
}

impl<const MAX_TAGS: usize, const NUM_THREADS: usize, const PORTS: usize>
    Harness<MAX_TAGS, NUM_THREADS, PORTS>
{
    fn new(lq_size: usize, sq_size: usize, seed: Option<u64>) -> Self {
        type Probe<const MT: usize, const NT: usize, const P: usize> =
            DTLBProbe<MT, NT, P, DCACHE_READ_PORTS, 32>;
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let dut = sim.add_named(
            "dtlb_probe",
            Probe::<MAX_TAGS, NUM_THREADS, PORTS>::construct(lq_size, sq_size),
        );
        let vm = sim.add_named("vm_ctx", VmCtxStub::construct());
        let dtlb_sink = sim.add_named("dtlb_sink", DtlbReqSink::construct());
        let probe_req_sink = sim.add_named("probe_req_sink", ProbeReqSink::construct());
        let pa_sink = sim.add_named("pa_sink", ProbePaSink::construct());
        let cancel_sink = sim.add_named("cancel_sink", ProbeCancelSink::construct());
        let result_sink = sim.add_named("result_sink", ResultSink::construct());

        {
            let mut d = dut.borrow_mut();
            bind(&mut d.vm_context_read, &vm, VmCtxStub::read_vm_context_ref());
            bind(&mut d.dtlb_req, &dtlb_sink, DtlbReqSink::recv_ref());
            bind(
                &mut d.dcache_va_probe_req,
                &probe_req_sink,
                ProbeReqSink::recv_ref(),
            );
            bind(&mut d.dcache_va_probe_pa, &pa_sink, ProbePaSink::recv_ref());
            bind(
                &mut d.dcache_va_probe_cancel,
                &cancel_sink,
                ProbeCancelSink::recv_ref(),
            );
            bind(&mut d.translate_result, &result_sink, ResultSink::recv_ref());
        }

        let mut io = Io {
            translate_req: Caller::unbound(),
            dtlb_resp: Caller::unbound(),
            l1_resp: Caller::unbound(),
            epoch_bump: Caller::unbound(),
        };
        bind(
            &mut io.translate_req,
            &dut,
            Probe::<MAX_TAGS, NUM_THREADS, PORTS>::translate_req_ref(),
        );
        bind(
            &mut io.dtlb_resp,
            &dut,
            Probe::<MAX_TAGS, NUM_THREADS, PORTS>::dtlb_resp_ref(),
        );
        bind(
            &mut io.l1_resp,
            &dut,
            Probe::<MAX_TAGS, NUM_THREADS, PORTS>::dcache_va_probe_resp_ref(),
        );
        bind(
            &mut io.epoch_bump,
            &dut,
            Probe::<MAX_TAGS, NUM_THREADS, PORTS>::epoch_bump_ref(),
        );
        let exts = vec![
            sim.declare_external(&io.translate_req),
            sim.declare_external(&io.dtlb_resp),
            sim.declare_external(&io.l1_resp),
            sim.declare_external(&io.epoch_bump),
        ];
        sim.elaborate().expect("elaborate DTLBProbe");
        Harness {
            sim,
            dut,
            _dtlb_sink: dtlb_sink,
            _probe_req_sink: probe_req_sink,
            pa_sink,
            cancel_sink,
            result_sink,
            io,
            _exts: exts,
        }
    }

    fn cycle(&mut self, f: impl FnOnce(&Io)) {
        let io = self.io.clone();
        let mut f = Some(f);
        self.sim.tick_with(|| {
            if let Some(f) = f.take() {
                f(&io);
            }
        });
    }

    fn tick(&mut self) {
        self.sim.tick();
    }

    fn tick_reset(&mut self) {
        self.sim.tick_reset();
    }

    /// Inspect latest in_flight entry (peeking `in_flight_next` if written this cycle,
    /// mirroring PyMTL3 post-tick observability).
    fn entry(&self, tag: usize) -> nova::cl::dtlb_probe::DtlbProbeEntry {
        let b = self.dut.borrow();
        if b.in_flight_next.valid() {
            b.in_flight_next.peek()[tag]
        } else {
            b.in_flight[tag]
        }
    }

    fn pa_calls(&self) -> Vec<(usize, u64)> {
        let b = self.pa_sink.borrow();
        (0..b.count).map(|i| (b.tags[i], b.paddrs[i])).collect()
    }

    fn cancel_calls(&self) -> Vec<usize> {
        let b = self.cancel_sink.borrow();
        (0..b.count).map(|i| b.tags[i]).collect()
    }

    fn results(&self) -> Vec<DtlbProbeResult> {
        let b = self.result_sink.borrow();
        (0..b.count).map(|i| b.results[i]).collect()
    }
}

fn make_default() -> Harness<128, 1, 1> {
    Harness::new(LQ_SIZE, SQ_SIZE, None)
}

fn treq(tag: usize, vaddr: u64, tid: usize, is_load: bool) -> TranslateReq {
    TranslateReq {
        tag,
        vaddr,
        tid,
        is_load,
        force_virt: false,
        ident: 0,
        era: None,
    }
}

fn dresp(tag: usize, paddr: u64, fault_code: u64, miss: bool) -> DtlbResp {
    DtlbResp {
        tag,
        paddr,
        fault: FaultInfo {
            fault_valid: fault_code != 0,
            fault_code,
            ..FAULT_NONE
        },
        miss,
        epoch: 0,
        hint: 0,
    }
}

// ---- TestReset ----

#[test]
fn test_after_reset_all_inactive() {
    let dut = make_default();
    let b = dut.dut.borrow();
    for i in 0..128 {
        assert!(!b.in_flight[i].active);
    }
}

#[test]
fn test_after_reset_no_pending() {
    let mut dut = make_default();
    dut.tick();
    assert!(dut.results().is_empty());
    assert!(dut.pa_calls().is_empty());
    assert!(dut.cancel_calls().is_empty());
}

// ---- TestTranslateReq ----

#[test]
fn test_translate_req_processed_after_tick() {
    let mut dut = make_default();
    dut.cycle(|io| {
        io.translate_req.call(treq(0, 0x1000, 0, true));
    });
    let e = dut.entry(0);
    assert!(e.active);
    assert_eq!(e.vaddr, 0x1000);
    assert!(e.l1_probed);
}

// ---- TestDTLBResp ----

#[test]
fn test_dtlb_hit_sets_paddr() {
    let mut dut = make_default();
    dut.cycle(|io| io.translate_req.call(treq(0, 0x1000, 0, true)));
    dut.cycle(|io| io.dtlb_resp.call(dresp(0, 0x2000, 0, false)));
    let e = dut.entry(0);
    assert_eq!(e.paddr, 0x2000);
    assert!(e.dtlb_done);
}

#[test]
fn test_dtlb_miss_keeps_waiting() {
    let mut dut = make_default();
    dut.cycle(|io| io.translate_req.call(treq(0, 0x1000, 0, true)));
    dut.cycle(|io| io.dtlb_resp.call(dresp(0, 0, 0, true)));
    let e = dut.entry(0);
    assert!(!e.dtlb_done);
    assert!(e.active);
}

#[test]
fn test_dtlb_fault_sends_result() {
    let mut dut = make_default();
    dut.cycle(|io| io.translate_req.call(treq(0, 0x1000, 0, true)));
    dut.cycle(|io| io.dtlb_resp.call(dresp(0, 0, 5, false)));
    let e = dut.entry(0);
    assert_eq!(e.fault, 5);
    assert!(e.result_sent);
}

// ---- TestL1Probe ----

#[test]
fn test_l1_hit_sends_result() {
    let mut dut = make_default();
    dut.cycle(|io| io.translate_req.call(treq(0, 0x1000, 0, true)));
    dut.cycle(|io| io.dtlb_resp.call(dresp(0, 0x2000, 0, false)));
    dut.cycle(|io| {
        io.l1_resp.call(VAProbeResp {
            tag: 0,
            hit: true,
            data: 0xDEAD,
        });
    });
    let e = dut.entry(0);
    assert!(e.l1_hit);
    assert_eq!(e.l1_data, 0xDEAD);
    assert!(e.result_sent);
}

#[test]
fn test_l1_miss_sends_result_no_data() {
    let mut dut = make_default();
    dut.cycle(|io| io.translate_req.call(treq(0, 0x1000, 0, true)));
    dut.cycle(|io| io.dtlb_resp.call(dresp(0, 0x2000, 0, false)));
    dut.cycle(|io| {
        io.l1_resp.call(VAProbeResp {
            tag: 0,
            hit: false,
            data: 0,
        });
    });
    let e = dut.entry(0);
    assert!(!e.l1_hit);
    assert!(e.result_sent);
}

// ---- TestVIPTCancellation ----

#[test]
fn test_l1_cancelled_on_dtlb_miss() {
    let mut dut = make_default();
    dut.cycle(|io| io.translate_req.call(treq(0, 0x1000, 0, true)));
    dut.cycle(|io| io.dtlb_resp.call(dresp(0, 0, 0, true)));
    assert!(dut.entry(0).l1_cancelled);
}

#[test]
fn test_l1_cancelled_on_dtlb_fault() {
    let mut dut = make_default();
    dut.cycle(|io| io.translate_req.call(treq(0, 0x1000, 0, true)));
    dut.cycle(|io| io.dtlb_resp.call(dresp(0, 0, 5, false)));
    assert!(dut.entry(0).l1_cancelled);
}

#[test]
fn test_dtlb_miss_recovery_sends_translate_result_l1_hit_false() {
    let mut dut = make_default();
    dut.cycle(|io| io.translate_req.call(treq(0, 0x1000, 0, true)));
    dut.cycle(|io| io.dtlb_resp.call(dresp(0, 0, 0, true)));
    assert!(dut.entry(0).l1_cancelled);
    assert!(dut.results().is_empty());
    // Page walk completes; result queued in result_push this cycle,
    // committed & fired on next cycle, sink commits on following tick.
    dut.cycle(|io| io.dtlb_resp.call(dresp(0, 0x4000, 0, false)));
    dut.tick(); // up_fire_result sends translate_result -> result_sink pending
    dut.tick(); // result_sink COMMIT logs it (observability lag)
    let results = dut.results();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].tag, 0);
    assert_eq!(results[0].paddr, 0x4000);
    assert_eq!(results[0].fault.fault_code, 0);
    assert!(!results[0].l1_hit);
    assert_eq!(results[0].l1_data, 0);
}

#[test]
fn test_dtlb_miss_recovery_does_not_send_va_probe_pa() {
    let mut dut = make_default();
    dut.cycle(|io| io.translate_req.call(treq(0, 0x1000, 0, true)));
    dut.cycle(|io| io.dtlb_resp.call(dresp(0, 0, 0, true)));
    dut.cycle(|io| io.dtlb_resp.call(dresp(0, 0x4000, 0, false)));
    dut.tick();
    assert!(dut.pa_calls().is_empty());
}

#[test]
fn test_l1_response_ignored_after_cancellation() {
    let mut dut = make_default();
    dut.cycle(|io| io.translate_req.call(treq(0, 0x1000, 0, true)));
    dut.cycle(|io| io.dtlb_resp.call(dresp(0, 0, 0, true)));
    dut.cycle(|io| {
        io.l1_resp.call(VAProbeResp {
            tag: 0,
            hit: true,
            data: 0xDEAD,
        });
    });
    dut.tick();
    dut.tick();
    assert!(!dut.entry(0).l1_hit);
    assert!(dut.results().is_empty());
}

#[test]
fn test_translate_req_resets_l1_cancelled() {
    let mut dut = make_default();
    dut.cycle(|io| io.translate_req.call(treq(0, 0x1000, 0, true)));
    dut.cycle(|io| io.dtlb_resp.call(dresp(0, 0, 0, true)));
    assert!(dut.entry(0).l1_cancelled);
    dut.cycle(|io| io.translate_req.call(treq(0, 0x2000, 0, true)));
    assert!(!dut.entry(0).l1_cancelled);
}

#[test]
fn test_cancel_leg_fires_on_miss_recovery() {
    let mut dut = make_default();
    dut.cycle(|io| io.translate_req.call(treq(0, 0x1000, 0, true)));
    dut.cycle(|io| io.dtlb_resp.call(dresp(0, 0, 0, true)));
    dut.tick();
    assert!(dut.cancel_calls().is_empty());
    dut.cycle(|io| io.dtlb_resp.call(dresp(0, 0x4000, 0, false)));
    dut.tick(); // cancel_sink commits + up_fire_result fires translate_result
    assert!(dut.pa_calls().is_empty());
    assert_eq!(dut.cancel_calls(), vec![0]);
    dut.tick(); // result_sink commits
    let results = dut.results();
    assert_eq!(results.len(), 1);
    assert!(!results[0].l1_hit);
}

#[test]
fn test_cancel_leg_fires_on_dtlb_fault() {
    let mut dut = make_default();
    dut.cycle(|io| io.translate_req.call(treq(0, 0x1000, 0, true)));
    dut.cycle(|io| io.dtlb_resp.call(dresp(0, 0, 5, false)));
    dut.tick();
    assert!(dut.pa_calls().is_empty());
    assert_eq!(dut.cancel_calls(), vec![0]);
}

#[test]
fn test_late_real_l1_response_after_cancel_is_dropped() {
    let mut dut = make_default();
    dut.cycle(|io| io.translate_req.call(treq(0, 0x1000, 0, true)));
    dut.cycle(|io| io.dtlb_resp.call(dresp(0, 0, 5, false)));
    dut.cycle(|io| {
        io.l1_resp.call(VAProbeResp {
            tag: 0,
            hit: true,
            data: 0xDEAD,
        });
    });
    dut.tick();
    dut.tick();
    assert!(!dut.entry(0).l1_hit);
    let results = dut.results();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].fault.fault_code, 5);
    assert!(!results[0].l1_hit);
}

// ---- TestMultiThread & Tag Space ----

#[test]
fn test_tag_space_accommodates_total_entries() {
    assert_eq!(max_tags_for(8, 8), 32);
    let _dut: Harness<32, 2, 1> = Harness::new(8, 8, None);
}

#[test]
fn test_tag_space_asymmetric_sizes_uses_max() {
    assert_eq!(max_tags_for(32, 16), 128);
    let _dut: Harness<128, 1, 1> = Harness::new(32, 16, None);
}

#[test]
fn test_translate_req_tid0_uses_tag_in_lq_partition() {
    let mut dut: Harness<32, 2, 1> = Harness::new(8, 8, None);
    dut.cycle(|io| io.translate_req.call(treq(0, 0x1000, 0, true)));
    let e = dut.entry(0);
    assert!(e.active);
    assert_eq!(e.tid, 0);
}

#[test]
fn test_translate_req_tid1_uses_tag_in_lq_partition() {
    let mut dut: Harness<32, 2, 1> = Harness::new(8, 8, None);
    dut.cycle(|io| io.translate_req.call(treq(4, 0x2000, 1, true)));
    let e = dut.entry(4);
    assert!(e.active);
    assert_eq!(e.tid, 1);
    assert_eq!(e.vaddr, 0x2000);
}

#[test]
fn test_both_threads_independent() {
    let mut dut: Harness<32, 2, 1> = Harness::new(8, 8, None);
    dut.cycle(|io| io.translate_req.call(treq(0, 0x1000, 0, true)));
    assert!(dut.entry(0).active);
    assert_eq!(dut.entry(0).tid, 0);
    dut.cycle(|io| io.translate_req.call(treq(4, 0x2000, 1, true)));
    assert!(dut.entry(0).active);
    assert_eq!(dut.entry(0).tid, 0);
    assert!(dut.entry(4).active);
    assert_eq!(dut.entry(4).tid, 1);
    assert_eq!(dut.entry(4).vaddr, 0x2000);
}

// ---- TestADR0019Ports ----

#[test]
fn test_dtlb_ports_param_exists() {
    assert_eq!(DTLB_PORTS, 5);
}

// ---- Ratchet checklist extras ----

#[test]
fn test_reset_and_rerun() {
    let mut dut = make_default();
    dut.cycle(|io| io.translate_req.call(treq(0, 0x1000, 0, true)));
    assert!(dut.entry(0).active);
    dut.tick_reset();
    assert!(!dut.entry(0).active);
    dut.cycle(|io| io.translate_req.call(treq(0, 0x3000, 0, true)));
    assert!(dut.entry(0).active);
    assert_eq!(dut.entry(0).vaddr, 0x3000);
}

#[test]
fn test_schedule_seed_invariance() {
    fn run(seed: Option<u64>) -> Vec<(usize, u64, bool, u64)> {
        let mut dut: Harness<128, 1, 1> = Harness::new(LQ_SIZE, SQ_SIZE, seed);
        dut.cycle(|io| io.translate_req.call(treq(0, 0x1000, 0, true)));
        dut.cycle(|io| io.dtlb_resp.call(dresp(0, 0x2000, 0, false)));
        dut.cycle(|io| {
            io.l1_resp.call(VAProbeResp {
                tag: 0,
                hit: true,
                data: 0xBEEF,
            });
        });
        dut.tick();
        dut.tick();
        dut.results()
            .into_iter()
            .map(|r| (r.tag, r.paddr, r.l1_hit, r.l1_data))
            .collect()
    }
    assert_eq!(run(None), run(Some(42)));
    assert_eq!(run(None), run(Some(7)));
}

#[test]
fn test_fst_trace_smoke() {
    let mut dut = make_default();
    let path = std::env::temp_dir().join("nova_dtlb_probe_trace.fst");
    dut.sim.trace_fst(&path).expect("trace starts");
    dut.cycle(|io| io.translate_req.call(treq(0, 0x1000, 0, true)));
    dut.cycle(|io| io.dtlb_resp.call(dresp(0, 0x2000, 0, false)));
    dut.tick();
    dut.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
}
