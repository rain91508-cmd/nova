//! Block-level tests for TlbiControllerCL (ADR 0013),
//! converted from `o3-block-tests/TlbiController/test_tlbi_controller_cl.py`.

use nova::cl::tlbi_controller::TlbiControllerCL;
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim};

#[cl_component]
struct TidSink {
    #[state(default = [0; 16])]
    pub calls: [usize; 16],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub in_q: PendingBatch<usize, 16>,
}

impl TidSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl TidSink {
    #[callee]
    pub fn recv(&mut self, tid: usize) {
        self.in_q.push(tid);
    }

    #[commit]
    pub fn commit(&mut self) {
        for tid in self.in_q.drain() {
            if self.len < 16 {
                self.calls[self.len] = tid;
                self.len += 1;
            }
        }
    }
}

struct Harness<const NT: usize = 1> {
    sim: Sim,
    dut: CompHandle<TlbiControllerCL<NT>>,
    inv_sink: CompHandle<TidSink>,
    comp_sink: CompHandle<TidSink>,
    tlbi_req: Caller<usize, ()>,
    sync_comp: Caller<usize, ()>,
}

impl<const NT: usize> Harness<NT> {
    fn new(seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let dut = sim.add_named("tlbi_ctrl", TlbiControllerCL::<NT>::construct());
        let inv_sink = sim.add_named("inv_sink", TidSink::construct());
        let comp_sink = sim.add_named("comp_sink", TidSink::construct());

        bind(
            &mut dut.borrow_mut().lsq_tlbi_inv,
            &inv_sink,
            TidSink::recv_ref(),
        );
        bind(
            &mut dut.borrow_mut().tlbi_complete,
            &comp_sink,
            TidSink::recv_ref(),
        );

        let mut tlbi_req = Caller::unbound();
        let mut sync_comp = Caller::unbound();
        bind(&mut tlbi_req, &dut, TlbiControllerCL::<NT>::tlbi_req_ref());
        bind(
            &mut sync_comp,
            &dut,
            TlbiControllerCL::<NT>::lsq_tlbi_sync_comp_ref(),
        );
        sim.declare_external(&tlbi_req);
        sim.declare_external(&sync_comp);
        sim.elaborate().expect("elaborate TlbiControllerCL");

        Harness {
            sim,
            dut,
            inv_sink,
            comp_sink,
            tlbi_req,
            sync_comp,
        }
    }

    fn send_req(&mut self, tid: usize) {
        let r = self.tlbi_req.clone();
        self.sim.tick_with(|| r.call(tid));
    }

    fn send_sync_comp(&mut self, tid: usize) {
        let s = self.sync_comp.clone();
        self.sim.tick_with(|| s.call(tid));
    }

    fn tick(&mut self) {
        self.sim.tick();
    }

    fn inv_calls(&self) -> Vec<usize> {
        let b = self.inv_sink.borrow();
        let mut out = b.calls[..b.len].to_vec();
        out.extend_from_slice(b.in_q.as_slice());
        out
    }

    fn comp_calls(&self) -> Vec<usize> {
        let b = self.comp_sink.borrow();
        let mut out = b.calls[..b.len].to_vec();
        out.extend_from_slice(b.in_q.as_slice());
        out
    }
}

#[test]
fn test_full_4step_barrier_flow_and_state_clear() {
    let mut h = Harness::<1>::new(None);
    h.send_req(0);
    // Registered: inv has not fired yet in the req cycle.
    assert!(h.inv_calls().is_empty());

    // Next tick: COMMIT sets in_flight=true, ONCE fires lsq_tlbi_inv(0).
    h.tick();
    assert_eq!(h.inv_calls(), vec![0]);
    assert!(h.dut.borrow().state_tlbi_in_flight[0]);
    assert!(!h.dut.borrow().state_inv_sent[0]);

    // Next tick: COMMIT sets inv_sent=true; no sync_comp yet -> no complete.
    h.tick();
    assert!(h.dut.borrow().state_inv_sent[0]);
    assert!(h.comp_calls().is_empty());

    // Send sync_comp(0), then tick to fire tlbi_complete(0), then tick to clear state.
    h.send_sync_comp(0);
    h.tick();
    assert_eq!(h.comp_calls(), vec![0]);
    h.tick();
    assert!(!h.dut.borrow().state_tlbi_in_flight[0]);
    assert!(!h.dut.borrow().state_inv_sent[0]);
    assert!(!h.dut.borrow().state_sync_comp[0]);
}

#[test]
fn test_sync_comp_before_req_does_not_fire_spurious_complete() {
    let mut h = Harness::<1>::new(None);
    h.send_sync_comp(0);
    h.tick();
    h.tick();
    assert!(h.comp_calls().is_empty());
}

#[test]
fn test_second_tlbi_after_first_completes() {
    let mut h = Harness::<1>::new(None);
    for expected_len in [1usize, 2] {
        h.send_req(0);
        h.tick();
        h.send_sync_comp(0);
        h.tick();
        h.tick();
        assert_eq!(h.inv_calls().len(), expected_len);
        assert_eq!(h.comp_calls().len(), expected_len);
        assert!(!h.dut.borrow().state_tlbi_in_flight[0]);
    }
}

#[test]
fn test_multiple_tids_independent() {
    let mut h = Harness::<2>::new(None);
    let r = h.tlbi_req.clone();
    h.sim.tick_with(|| {
        r.call(0);
        r.call(1);
    });
    h.tick();
    h.tick();
    assert_eq!(h.inv_calls(), vec![0, 1]);
    assert!(h.dut.borrow().state_inv_sent[0]);
    assert!(h.dut.borrow().state_inv_sent[1]);

    // Complete tid=0 only; tid=1 remains in flight.
    h.send_sync_comp(0);
    h.tick();
    h.tick();
    assert_eq!(h.comp_calls(), vec![0]);
    assert!(!h.dut.borrow().state_tlbi_in_flight[0]);
    assert!(h.dut.borrow().state_tlbi_in_flight[1]);
    assert!(h.dut.borrow().state_inv_sent[1]);
}

#[test]
fn test_reset_and_rerun() {
    let mut h = Harness::<1>::new(None);
    h.send_req(0);
    h.tick();
    assert!(h.dut.borrow().state_tlbi_in_flight[0]);
    h.sim.tick_reset();
    assert!(!h.dut.borrow().state_tlbi_in_flight[0]);
    assert!(!h.dut.borrow().state_inv_sent[0]);
    assert!(h.inv_calls().is_empty());

    h.send_req(0);
    h.tick();
    assert_eq!(h.inv_calls(), vec![0]);
}

#[test]
fn test_schedule_seed_invariance_and_fst_trace() {
    fn run(seed: Option<u64>) -> (Vec<usize>, Vec<usize>) {
        let mut h = Harness::<2>::new(seed);
        h.send_req(0);
        h.tick();
        h.send_sync_comp(0);
        h.tick();
        h.tick();
        (h.inv_calls(), h.comp_calls())
    }
    assert_eq!(run(None), run(Some(42)));
    assert_eq!(run(None), run(Some(7)));

    let mut h = Harness::<1>::new(None);
    let path = std::env::temp_dir().join("nova_tlbi_ctrl_trace.fst");
    h.sim.trace_fst(&path).expect("trace starts");
    h.send_req(0);
    h.tick();
    h.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
}
