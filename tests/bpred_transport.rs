use nova::cl::bpred_unit_v2::transport::{
    FinalizedWindow, StageOneWindow, TerminalTriple, WindowTransport, EMPTY_WINDOW,
};
use nova::cl::bpred_unit_v2::transport::pure::vet_l2;
use nova::cl::types::{BranchType, CPredWindowResp, BTB_WINDOW_REC_EMPTY};
use ratchet::{bind, Caller, Sim};

fn window(base: u64, members: usize) -> StageOneWindow {
    let mut w = StageOneWindow {
        start_pc: base,
        window_base: base,
        history_image: 7,
        provisional: TerminalTriple {
            terminal_idx: -1,
            end_pc: base + 32,
            target: None,
        },
        ..EMPTY_WINDOW
    };
    w.l2_window.count = members;
    w.l2_window.window_base = base;
    w
}

#[test]
fn l2_vetting_distinguishes_replay_filtering_from_an_empty_window() {
    let mut w = window(0x1000, 0);
    let mut values = CPredWindowResp::default();
    assert!(vet_l2(&w, &values, false).is_none());

    w.start_pc = 0x1012;
    w.suppress_start = true;
    w.l2_window.count = 3;
    for (index, offset) in [2, 9, 13].into_iter().enumerate() {
        w.l2_window.records[index] = nova::cl::types::BTBWindowRecord {
            valid: true,
            offset,
            br_type: BranchType::DirectCond,
            target: 0,
            ..BTB_WINDOW_REC_EMPTY
        };
        values.counters[offset as usize] = 3;
    }
    w.sat_bitmap = 1 << 13;
    w.taken_mask = 1 << 13;
    let result = vet_l2(&w, &values, false).expect("nonempty L2");
    assert_eq!(result.triple.terminal_idx, 13);
    assert_eq!(result.triple.end_pc, 0x101c);
    assert_eq!(result.triple.target, Some(0));
    assert_eq!(result.counter_fill_slots, 1 << 13);
    assert_eq!(result.merged_sat_bitmap, 1 << 13);

    w.start_pc = 0x101a;
    let result = vet_l2(&w, &values, false).expect("filtered L2 is still a comparison");
    assert_eq!(result.triple, w.provisional);
    assert_eq!(result.counter_fill_slots, 0);
    assert_eq!(w.l2_window.count, 3);
}

#[test]
fn in_order_finalize_retry_and_void_preserve_the_right_records() {
    type Pipe = WindowTransport<1, 2>;
    let mut sim = Sim::new();
    let pipe = sim.add_named("transport", Pipe::construct());
    let mut accept = Caller::unbound();
    let mut due = Caller::unbound();
    let mut finalize = Caller::unbound();
    let mut repair = Caller::unbound();
    let mut retry = Caller::unbound();
    let mut finalized = Caller::unbound();
    let mut void = Caller::unbound();
    bind(&mut accept, &pipe, Pipe::accept_ref());
    bind(&mut due, &pipe, Pipe::due_head_ref());
    bind(&mut finalize, &pipe, Pipe::finalize_ref());
    bind(&mut repair, &pipe, Pipe::retry_after_repair_ref());
    bind(&mut retry, &pipe, Pipe::retry_pending_ref());
    bind(&mut finalized, &pipe, Pipe::finalized_record_ref());
    bind(&mut void, &pipe, Pipe::void_inflight_ref());
    sim.declare_external(&accept);
    sim.declare_external(&due);
    sim.declare_external(&finalize);
    sim.declare_external(&repair);
    sim.declare_external(&retry);
    sim.declare_external(&finalized);
    sim.declare_external(&void);
    sim.elaborate().expect("elaborate multi-cycle prediction transport");

    let older = window(0x1000, 0);
    let mut revisited = window(0x1020, 1);
    revisited.suppress_start = true;
    sim.tick_with(|| {
        assert!(due.call(0).is_none());
        assert_eq!(accept.call(older).in_flight_id, 0);
        assert!(finalized.call(0).is_none());
    });
    sim.tick_with(|| {
        assert_eq!(due.call(0).unwrap().window, older);
        assert_eq!(accept.call(revisited).in_flight_id, 1);
    });
    let entry = FinalizedWindow {
        tid: 0,
        start_pc: older.start_pc,
        window_base: older.window_base,
        bb_idx: 3,
        prediction: older.provisional,
        slots_valid: 0,
        is_branch: false,
    };
    sim.tick_with(|| {
        assert!(!accept.rdy());
        assert_eq!(due.call(0).unwrap().window, older);
        finalize.call((0, 0, 3, None));
    });
    sim.tick_with(|| {
        assert_eq!(finalized.call(0), Some(entry));
        assert_eq!(due.call(0).unwrap().window, revisited);
        accept.call(window(0x1040, 0));
        repair.call((0, 1, TerminalTriple {
            terminal_idx: 2,
            end_pc: 0x1026,
            target: Some(0),
        }));
    });
    sim.tick_with(|| {
        assert!(due.call(0).is_none());
        assert_eq!(finalized.call(0), Some(entry));
        let notice = retry.call(0).expect("retry notice");
        assert_eq!(notice.window_base, revisited.window_base);
        assert_eq!(notice.in_flight_id, 1);
        accept.call(revisited);
    });
    sim.tick_with(|| void.call(0));
    sim.tick_with(|| {
        assert!(due.call(0).is_none());
        assert!(finalized.call(0).is_none());
        assert!(retry.call(0).is_none());
    });
    let q = pipe.borrow();
    assert_eq!(q.finalize_count.get(), 1);
    assert_eq!(q.retry_total.get(), 1);
    assert_eq!(
        q.triple_compared.get() + q.l2_abstain_fallback.get(),
        q.finalize_count.get() + q.retry_total.get(),
    );
}
