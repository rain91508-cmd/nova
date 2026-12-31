use nova::cl::bac_v2::BACV2;
use nova::cl::bpred_unit_v2::transport::{
    FinalizedWindow, Provisional, TerminalTriple, WindowRetry,
};
use nova::cl::ftq::FTQ;
use nova::cl::types::{
    BPUPredictFTReq, BPUSquashReq, BPUUpdateReq, BTBFlushReq, BranchResolve, BranchTrainWork,
    FetchResteerReq, PopHeadReq, TermKind,
};
use ratchet::{bind, cl_component, cl_impl, Caller, Pending, Sim};

type Bac = BACV2<1, false, false>;
type Queue = FTQ<4, 1>;

#[cl_component]
struct Predictor {
    #[state(default = None)]
    last: Option<BPUPredictFTReq>,
    #[state(default = 0)]
    issued: usize,
    #[state(default = None)]
    record: Option<FinalizedWindow>,
    #[state(default = None)]
    retry: Option<WindowRetry>,
    #[state(default = false)]
    full: bool,
    #[pending(vis = bypass)]
    issue: Pending<BPUPredictFTReq>,
    #[pending]
    accepted: Pending<BPUPredictFTReq>,
    #[pending]
    publish: Pending<(Option<FinalizedWindow>, Option<WindowRetry>)>,
    #[pending]
    take: Pending<()>,
    #[pending]
    take_retry: Pending<()>,
    #[pending]
    discard: Pending<()>,
    #[pending]
    notify: Pending<bool>,
    #[caller]
    answer: Caller<(usize, Provisional), ()>,
}

#[cl_impl]
impl Predictor {
    #[callee(vis = bypass)]
    fn request(&mut self, req: BPUPredictFTReq) {
        self.issue.set(req);
    }

    #[callee]
    fn set_outputs(&mut self, publish: (Option<FinalizedWindow>, Option<WindowRetry>)) {
        self.publish.set(publish);
    }

    #[callee]
    fn finalized(&self, _tid: usize) -> Option<FinalizedWindow> {
        self.record
    }

    #[callee]
    fn consume(&mut self, _tid: usize) {
        self.take.set(());
    }

    #[callee]
    fn retry(&mut self, _tid: usize) -> Option<WindowRetry> {
        if self.retry.is_some() {
            self.take_retry.set(());
        }
        self.retry
    }

    #[callee]
    fn void(&mut self, _tid: usize) {
        self.discard.set(());
    }

    #[callee]
    fn notify(&mut self, info: (usize, bool)) {
        self.notify.set(info.1);
    }

    #[callee]
    fn unused_predict(&self, _req: BPUPredictFTReq) {
        panic!("the one-cycle port was called in multi-cycle mode");
    }

    #[callee]
    fn update(&self, _req: BPUUpdateReq) {}

    #[callee]
    fn squash(&self, _req: BPUSquashReq) {}

    #[callee]
    fn reachable(&self, _query: (usize, usize)) -> bool {
        true
    }

    #[callee]
    fn resolve(&self, _req: BranchResolve) {}

    #[callee]
    fn train_filter(&self, _req: BranchResolve) -> BranchTrainWork {
        BranchTrainWork { counter: false, install: false }
    }

    #[callee]
    fn released_rows(&self, _tid: usize) -> [u64; 4] {
        [0; 4]
    }

    #[callee]
    fn flush(&self, _req: BTBFlushReq) {}

    #[callee]
    fn clear(&self, _key: u64) {}

    #[once]
    fn answer_request(&mut self) {
        if let Some(req) = self.issue.try_consume() {
            let provisional = Provisional {
                in_flight_id: self.issued,
                window_base: req.window_base,
                prediction: TerminalTriple {
                    terminal_idx: -1,
                    end_pc: req.window_base.wrapping_add(32),
                    target: None,
                },
            };
            self.answer.call((req.tid, provisional));
            self.accepted.set(req);
        }
    }

    #[commit]
    fn commit(&mut self) {
        if let Some(issue) = self.accepted.try_consume() {
            self.last = Some(issue);
            self.issued = self.issued.wrapping_add(1);
        }
        if self.take.try_consume().is_some() {
            self.record = None;
        }
        if self.take_retry.try_consume().is_some() {
            self.retry = None;
        }
        if let Some((record, retry)) = self.publish.try_consume() {
            self.record = record;
            self.retry = retry;
        }
        if self.discard.try_consume().is_some() {
            self.record = None;
        }
        if let Some(full) = self.notify.try_consume() {
            self.full = full;
        }
    }
}

fn finalized(start_pc: u64, bb_idx: usize) -> FinalizedWindow {
    let window_base = start_pc & !31;
    FinalizedWindow {
        tid: 0,
        bb_idx,
        start_pc,
        window_base,
        prediction: TerminalTriple { terminal_idx: -1, end_pc: window_base + 32, target: None },
        slots_valid: 0,
        is_branch: false,
    }
}

#[test]
fn finalized_elder_rewinds_younger_window_and_replay_waits_for_insertion() {
    let mut sim = Sim::new();
    let bac = sim.add_named("bac", Bac::construct_multi_cycle());
    let bpu = sim.add_named("predictor", Predictor::cl_new());
    let ftq = sim.add_named("ftq", Queue::construct());
    {
        let mut b = bac.borrow_mut();
        bind(&mut b.bpu_predict_ft, &bpu, Predictor::unused_predict_ref());
        bind(&mut b.bpu_predict_ft_accept[0], &bpu, Predictor::request_ref());
        bind(&mut b.bpu_finalized_record[0], &bpu, Predictor::finalized_ref());
        bind(&mut b.bpu_consume_finalized[0], &bpu, Predictor::consume_ref());
        bind(&mut b.bpu_retry_pending[0], &bpu, Predictor::retry_ref());
        bind(&mut b.bpu_void_inflight[0], &bpu, Predictor::void_ref());
        bind(&mut b.bpu_notify_ftq_full[0], &bpu, Predictor::notify_ref());
        bind(&mut b.bpu_update, &bpu, Predictor::update_ref());
        bind(&mut b.bpu_squash, &bpu, Predictor::squash_ref());
        bind(&mut b.bpu_is_reachable, &bpu, Predictor::reachable_ref());
        bind(&mut b.bpu_resolve[0], &bpu, Predictor::resolve_ref());
        bind(&mut b.bpu_train_filter, &bpu, Predictor::train_filter_ref());
        bind(&mut b.bpu_released_rows, &bpu, Predictor::released_rows_ref());
        bind(&mut b.bpu_btb_flush, &bpu, Predictor::flush_ref());
        bind(&mut b.btb_clear_req, &bpu, Predictor::clear_ref());
        bind(&mut b.ftq_insert, &ftq, Queue::bac_to_ftq_ref());
        bind(&mut b.ftq_squash, &ftq, Queue::squash_ref());
        bind(&mut b.ftq_reset_state, &ftq, Queue::reset_state_ref());
        bind(&mut b.ftq_is_full, &ftq, Queue::is_full_ref());
        bind(&mut b.ftq_window_space, &ftq, Queue::window_space_ref());
        bind(&mut b.ftq_window_capacity[0], &ftq, Queue::window_capacity_ref());
        bind(&mut b.ftq_early_insert_pair[0], &ftq, Queue::early_insert_pair_ref());
        bind(&mut b.ftq_confirm_ft[0], &ftq, Queue::confirm_ft_ref());
        bind(&mut b.ftq_override_ft[0], &ftq, Queue::override_ft_ref());
        bind(&mut b.ftq_retry_ft[0], &ftq, Queue::retry_ft_ref());
        bind(&mut b.ftq_is_ready, &ftq, Queue::is_ready_ref());
        bind(&mut b.ftq_bb_idx_covering, &ftq, Queue::bb_idx_covering_pc_ref());
    }
    bind(&mut bpu.borrow_mut().answer, &bac, Bac::predict_provisional_in_ref());

    let mut seed = Caller::unbound();
    let mut publish = Caller::unbound();
    let mut resteer = Caller::unbound();
    let mut pop = Caller::unbound();
    bind(&mut seed, &bac, Bac::set_pc_ref());
    bind(&mut publish, &bpu, Predictor::set_outputs_ref());
    bind(&mut resteer, &bac, Bac::fetch_resteer_ref());
    bind(&mut pop, &ftq, Queue::pop_head_ref());
    sim.declare_external(&seed);
    sim.declare_external(&publish);
    sim.declare_external(&resteer);
    sim.declare_external(&pop);
    sim.elaborate().expect("elaborate BAC with multi-cycle predictor fixture");

    sim.tick_with(|| seed.call((0, 0x1000)));
    sim.tick();
    sim.tick();
    sim.tick_with(|| publish.call((
        Some(finalized(0x1000, 4)),
        Some(WindowRetry { in_flight_id: 1, window_base: 0x1020 }),
    )));
    // Early FTQ: 2 provisional windows are already in FTQ with bb_idx == None.
    assert_eq!(bac.borrow().state_bac_pc[0], 0x1000);
    assert_eq!(bac.borrow().state_l2.lookahead_pc[0], 0x1040);
    assert_eq!(bac.borrow().state_l2.windows_in_flight[0], 2);
    assert_eq!(ftq.borrow().count[0], 2);
    assert_eq!(ftq.borrow().peek_head(0).unwrap().ft_bb_idx, None);

    // Next tick commits publish and BAC confirms finalized(0x1000, 4) + cuts retry(0x1020).
    sim.tick();
    sim.tick();
    assert_eq!(bac.borrow().state_bac_pc[0], 0x1020);
    assert_eq!(bac.borrow().retry_consumed.get(), 1);
    let head = ftq.borrow().peek_head(0).unwrap();
    assert_eq!(head.ft_bb_idx, Some(4));
    assert_eq!(head.term_slot, Some(15));
    assert_eq!(head.term_kind, TermKind::NoTerminal);

    // Fetch replay resteer voids in-flight/finalized records and flushes FTQ.
    sim.tick_with(|| resteer.call(FetchResteerReq {
        tid: 0,
        next_pc: 0x103e,
        bb_idx: Some(4),
        replay: true,
        clear_key: Some(0x103e),
    }));
    // Next tick commits void/resteer and issues the replay window with suppress_start.
    sim.tick();
    assert!(bpu.borrow().record.is_none());
    assert!(ftq.borrow().is_empty(0));
    // Commit the issued replay window and stage a retry for it.
    sim.tick();
    assert!(bpu.borrow().last.unwrap().suppress_start);
    assert_eq!(bpu.borrow().last.unwrap().start_pc, 0x103e);
    let replay_issued = bpu.borrow().issued;
    sim.tick_with(|| publish.call((
        None,
        Some(WindowRetry { in_flight_id: replay_issued - 1, window_base: 0x1020 }),
    )));
    // Replay is in flight, so BAC stalls new issues until retry arrives.
    sim.tick();
    assert_eq!(bpu.borrow().issued, replay_issued);
    // Retry was consumed on the previous tick and re-issues the suppressed replay window.
    sim.tick();
    sim.tick();
    assert_eq!(bpu.borrow().issued, replay_issued + 1);
    assert!(bpu.borrow().last.unwrap().suppress_start);
    assert_eq!(bpu.borrow().last.unwrap().start_pc, 0x103e);
    assert_eq!(bac.borrow().state_bac_pc[0], 0x103e);
    assert_eq!(bac.borrow().retry_consumed.get(), 2);

    // Confirm the replay window; once confirmed, BAC advances past 0x103e and clears suppress_start.
    sim.tick_with(|| publish.call((Some(finalized(0x103e, 5)), None)));
    sim.tick();
    sim.tick();
    assert_eq!(bac.borrow().state_bac_pc[0], 0x1040);
    assert_eq!(ftq.borrow().peek_head(0).unwrap().start_pc, 0x103e);
    assert_eq!(ftq.borrow().peek_head(0).unwrap().ft_bb_idx, Some(5));
    sim.tick_with(|| pop.call(PopHeadReq { tid: 0, ft_end_pc: 0x1040 }));
    sim.tick();
    sim.tick();
    assert!(!bpu.borrow().last.unwrap().suppress_start);

    // A pending retry superseded by a redirect (set_pc) is counted as superseded.
    sim.tick_with(|| publish.call((
        None, Some(WindowRetry { in_flight_id: 0, window_base: 0x1040 }),
    )));
    sim.tick_with(|| seed.call((0, 0x2000)));
    sim.tick();
    assert_eq!(bac.borrow().state_bac_pc[0], 0x2000);
    assert_eq!(bac.borrow().state_l2.lookahead_pc[0], 0x2000);
    assert_eq!(bac.borrow().retry_consumed.get(), 2);
    assert_eq!(bac.borrow().retry_superseded.get(), 1);
    assert_eq!(bac.borrow().state_l2.windows_in_flight[0], 0);
}

#[test]
#[should_panic(expected = "zero windows_in_flight")]
fn finalized_consume_with_zero_windows_in_flight_panics() {
    let mut sim = Sim::new();
    let bac = sim.add_named("bac", Bac::construct_multi_cycle());
    let bpu = sim.add_named("predictor", Predictor::cl_new());
    let ftq = sim.add_named("ftq", Queue::construct());
    {
        let mut b = bac.borrow_mut();
        bind(&mut b.bpu_predict_ft, &bpu, Predictor::unused_predict_ref());
        bind(&mut b.bpu_predict_ft_accept[0], &bpu, Predictor::request_ref());
        bind(&mut b.bpu_finalized_record[0], &bpu, Predictor::finalized_ref());
        bind(&mut b.bpu_consume_finalized[0], &bpu, Predictor::consume_ref());
        bind(&mut b.bpu_retry_pending[0], &bpu, Predictor::retry_ref());
        bind(&mut b.bpu_void_inflight[0], &bpu, Predictor::void_ref());
        bind(&mut b.bpu_notify_ftq_full[0], &bpu, Predictor::notify_ref());
        bind(&mut b.bpu_update, &bpu, Predictor::update_ref());
        bind(&mut b.bpu_squash, &bpu, Predictor::squash_ref());
        bind(&mut b.bpu_is_reachable, &bpu, Predictor::reachable_ref());
        bind(&mut b.bpu_resolve[0], &bpu, Predictor::resolve_ref());
        bind(&mut b.bpu_train_filter, &bpu, Predictor::train_filter_ref());
        bind(&mut b.bpu_released_rows, &bpu, Predictor::released_rows_ref());
        bind(&mut b.bpu_btb_flush, &bpu, Predictor::flush_ref());
        bind(&mut b.btb_clear_req, &bpu, Predictor::clear_ref());
        bind(&mut b.ftq_insert, &ftq, Queue::bac_to_ftq_ref());
        bind(&mut b.ftq_squash, &ftq, Queue::squash_ref());
        bind(&mut b.ftq_reset_state, &ftq, Queue::reset_state_ref());
        bind(&mut b.ftq_is_full, &ftq, Queue::is_full_ref());
        bind(&mut b.ftq_window_space, &ftq, Queue::window_space_ref());
        bind(&mut b.ftq_window_capacity[0], &ftq, Queue::window_capacity_ref());
        bind(&mut b.ftq_early_insert_pair[0], &ftq, Queue::early_insert_pair_ref());
        bind(&mut b.ftq_confirm_ft[0], &ftq, Queue::confirm_ft_ref());
        bind(&mut b.ftq_override_ft[0], &ftq, Queue::override_ft_ref());
        bind(&mut b.ftq_retry_ft[0], &ftq, Queue::retry_ft_ref());
        bind(&mut b.ftq_is_ready, &ftq, Queue::is_ready_ref());
        bind(&mut b.ftq_bb_idx_covering, &ftq, Queue::bb_idx_covering_pc_ref());
    }
    bind(&mut bpu.borrow_mut().answer, &bac, Bac::predict_provisional_in_ref());

    sim.elaborate().expect("elaborate BAC underflow test");

    // Put BAC in Running with windows_in_flight == 0 and a spurious finalized record.
    {
        let mut b = bac.borrow_mut();
        b.state_bac_pc[0] = 0x1000;
        b.state_l2.lookahead_pc[0] = 0x1000;
        b.state_status[0] = nova::cl::types::BAC_STATUS_RUNNING;
    }
    bpu.borrow_mut().record = Some(finalized(0x1000, 0));
    sim.tick();
}
