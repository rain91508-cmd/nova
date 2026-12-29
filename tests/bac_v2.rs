//! End-to-end integration tests for BACV2 wired to real BPredUnitV2CL,
//! BTBBankV2, GshareV2CL, RAS, SimpleIndirectPredictor, and FTQ:
//! sequential fall-through FT generation, Commit corrective squash with a
//! companion resolve installing a taken branch, and a subsequent
//! BTB-hit taken FT jumping to target, seed invariance, reset, and FST trace.

use nova::cl::bac_v2::BACV2;
use nova::cl::bpred_unit_v2::BPredUnitV2CL;
use nova::cl::btb_bank_v2::BTBBankV2;
use nova::cl::ftq::FTQ;
use nova::cl::gshare_v2::GshareV2CL;
use nova::cl::indirect_pred::SimpleIndirectPredictor;
use nova::cl::params::{FT_SIZE, FT_SIZE_SLOTS};
use nova::cl::ras::RAS;
use nova::cl::types::{BACBackwardCtrlBus, BranchResolve, BranchType, FetchResteerReq, PopHeadReq, TermKind};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, Sim};

type BacDUT = BACV2<1>;
type BpuDUT = BPredUnitV2CL<16, 1, 10>;
type BtbDUT = BTBBankV2<16, 16, 4, 16, FT_SIZE, FT_SIZE_SLOTS, 17, 1>;
type GshDUT = GshareV2CL<256, 10, 2, 1, 16>;
type RasDUT = RAS<16, 1, 16>;
type IpredDUT = SimpleIndirectPredictor<16, 1, 16>;
type FtqDUT = FTQ<8, 1>;

#[cl_component]
struct BusyRepairPort {}

#[cl_impl]
impl BusyRepairPort {
    #[callee(rdy = false)]
    fn clear(&self, _key: u64) {}
}

struct Harness {
    sim: Sim,
    bac: CompHandle<BacDUT>,
    ftq: CompHandle<FtqDUT>,
    tick_in: Caller<BACBackwardCtrlBus<1>, ()>,
    resteer_in: Caller<FetchResteerReq, ()>,
    set_pc_in: Caller<(usize, u64), ()>,
    clear_in: Caller<(usize, u64), ()>,
    ftq_pop_in: Caller<PopHeadReq, ()>,
}

impl Harness {
    fn new(seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let bac = sim.add_named("bac", BacDUT::construct());
        let bpu = sim.add_named("bpu", BpuDUT::construct(false));
        let btb = sim.add_named("btb", BtbDUT::construct(0));
        let gsh = sim.add_named("gsh", GshDUT::construct());
        let ras = sim.add_named("ras", RasDUT::construct());
        let ipred = sim.add_named("ipred", IpredDUT::construct_default());
        let ftq = sim.add_named("ftq", FtqDUT::construct());
        let busy_clear = sim.add_named("busy_clear", BusyRepairPort::cl_new());

        // Wire BAC <-> BTB, BPU, FTQ.
        {
            let mut b = bac.borrow_mut();
            bind(&mut b.btb_clear_req, &busy_clear, BusyRepairPort::clear_ref());
            bind(&mut b.bpu_predict_ft, &bpu, BpuDUT::predict_ft_ref());
            bind(&mut b.bpu_update, &bpu, BpuDUT::update_ref());
            bind(&mut b.bpu_squash, &bpu, BpuDUT::squash_ref());
            bind(&mut b.bpu_is_reachable, &bpu, BpuDUT::is_reachable_ref());
            bind(&mut b.bpu_resolve[0], &bpu, BpuDUT::resolve_ref(0));
            bind(&mut b.bpu_train_filter, &bpu, BpuDUT::train_filter_ref());
            bind(&mut b.bpu_released_rows, &bpu, BpuDUT::released_rows_ref());
            bind(&mut b.bpu_btb_flush, &bpu, BpuDUT::btb_flush_req_ref());
            bind(&mut b.ftq_insert, &ftq, FtqDUT::bac_to_ftq_ref());
            bind(&mut b.ftq_squash, &ftq, FtqDUT::squash_ref());
            bind(&mut b.ftq_reset_state, &ftq, FtqDUT::reset_state_ref());
            bind(&mut b.ftq_is_full, &ftq, FtqDUT::is_full_ref());
            bind(&mut b.ftq_window_space, &ftq, FtqDUT::window_space_ref());
            bind(&mut b.ftq_is_ready, &ftq, FtqDUT::is_ready_ref());
            bind(&mut b.ftq_bb_idx_covering, &ftq, FtqDUT::bb_idx_covering_pc_ref());
        }

        // Wire BPU <-> BAC responses & sub-predictors.
        {
            let mut p = bpu.borrow_mut();
            bind(&mut p.predict_resp, &bac, BacDUT::predict_resp_in_ref());
            bind(&mut p.squash_resp, &bac, BacDUT::squash_resp_in_ref());
            bind(&mut p.btb_window_req, &btb, BtbDUT::fixed_window_req_ref());
            bind(&mut p.btb_update, &btb, BtbDUT::update_req_ref());
            bind(&mut p.btb_flush, &btb, BtbDUT::flush_req_ref());
            bind(&mut p.cpred_batch_lookup, &gsh, GshDUT::batch_lookup_req_ref());
            bind(&mut p.cpred_update_hist, &gsh, GshDUT::update_hist_req_ref());
            bind(&mut p.cpred_train, &gsh, GshDUT::train_req_ref());
            bind(&mut p.cpred_set_ghr, &gsh, GshDUT::set_ghr_req_ref());
            bind(&mut p.cpred_squash_to, &gsh, GshDUT::squash_to_req_ref());
            bind(&mut p.cpred_chkpt_alloc, &gsh, GshDUT::chkpt_alloc_ref());
            bind(&mut p.cpred_release_head, &gsh, GshDUT::release_head_req_ref());
            bind(&mut p.cpred_curr_ghr, &gsh, GshDUT::curr_ghr_ref());
            bind(&mut p.cpred_chkpt_ghr, &gsh, GshDUT::chkpt_ghr_at_ref());
            bind(&mut p.ras_push, &ras, RasDUT::push_req_ref());
            bind(&mut p.ras_pop, &ras, RasDUT::pop_req_ref());
            bind(&mut p.ras_squash_to, &ras, RasDUT::squash_to_req_ref());
            bind(&mut p.ras_commit, &ras, RasDUT::commit_req_ref());
            bind(&mut p.ipred_lookup, &ipred, IpredDUT::lookup_req_ref());
            bind(&mut p.ipred_spec_update, &ipred, IpredDUT::spec_update_req_ref());
            bind(&mut p.ipred_correct, &ipred, IpredDUT::correct_req_ref());
            bind(&mut p.ipred_squash_to, &ipred, IpredDUT::squash_to_req_ref());
            bind(&mut p.ipred_commit, &ipred, IpredDUT::commit_req_ref());
        }

        let mut tick_in = Caller::unbound();
        let mut resteer_in = Caller::unbound();
        let mut set_pc_in = Caller::unbound();
        let mut clear_in = Caller::unbound();
        let mut ftq_pop_in = Caller::unbound();
        bind(&mut tick_in, &bac, BacDUT::tick_req_ref());
        bind(&mut resteer_in, &bac, BacDUT::fetch_resteer_ref());
        bind(&mut set_pc_in, &bac, BacDUT::set_pc_ref());
        bind(&mut clear_in, &bac, BacDUT::clear_states_ref());
        bind(&mut ftq_pop_in, &ftq, FtqDUT::pop_head_ref());

        sim.declare_external(&tick_in);
        sim.declare_external(&resteer_in);
        sim.declare_external(&set_pc_in);
        sim.declare_external(&clear_in);
        sim.declare_external(&ftq_pop_in);
        sim.elaborate()
            .expect("elaborate BACV2 + BPredUnitV2CL + BTBBankV2 + GshareV2 + RAS + IPred + FTQ");

        Harness {
            sim,
            bac,
            ftq,
            tick_in,
            resteer_in,
            set_pc_in,
            clear_in,
            ftq_pop_in,
        }
    }
}

#[test]
fn test_bac_v2_fallthrough_corrective_squash_btb_hit_and_fst() {
    let mut h = Harness::new(Some(42));
    let tick = h.tick_in.clone();
    let spc = h.set_pc_in.clone();

    // 1. Seed PC = 0x1000 and run ticks so BAC generates first fall-through FT [0x1000, 0x1020).
    h.sim.tick_with(|| spc.call((0, 0x1000)));
    assert!(h.ftq.borrow().is_empty(0)); // Insert becomes visible at the next edge.
    h.sim.tick();
    assert_eq!(h.bac.borrow().state_perf_fts_inserted.get(), 1);
    let head0 = h.ftq.borrow().peek_head(0).expect("FT0 in FTQ");
    assert_eq!(head0.start_pc, 0x1000);
    assert_eq!(head0.end_pc, 0x1020);
    assert_eq!(head0.term_kind, TermKind::NoTerminal);
    assert!(!head0.pred_target_valid);
    assert_eq!(head0.term_slot, Some(15));
    let bb0 = head0.ft_bb_idx.expect("bb_idx assigned");

    // 2. Commit corrective squash: unconditional branch at 0x1004 (4B, key=0x1006, slot=3) -> target 0x2000.
    //    The companion resolve installs the BTB record after the squash issues.
    let mut bc = BACBackwardCtrlBus::<1>::default();
    bc.commit[0].squash = true;
    bc.commit[0].mispredict = true;
    bc.commit[0].misp_pc = 0x1004;
    bc.commit[0].pc = 0x2000;
    bc.commit[0].branch_taken = true;
    bc.commit[0].misp_branch_type = BranchType::DirectUncond;
    bc.commit[0].misp_is_uncond = true;
    bc.commit[0].misp_inst_size_bytes = 4;
    bc.commit[0].bb_idx = Some(bb0);
    bc.squash_alloc_no[0] = Some(4);
    bc.train_companion[0] = Some(BranchResolve {
        tid: 0,
        rob_idx: 4,
        alloc_no: 4,
        bb_idx: bb0,
        pc: 0x1004,
        inst_size: 1,
        taken: true,
        target: 0x2000,
        branch_type: BranchType::DirectUncond,
        is_uncond: true,
        mispredict: true,
    });
    h.sim.tick_with(|| tick.call(bc));
    h.sim.tick();
    assert_eq!(h.bac.borrow().state_bac_pc[0], 0x2000);
    assert!(h.ftq.borrow().is_empty(0));

    // 3. Re-anchor PC back to 0x1000 via bulk squash -> next FT hits the newly installed BTB entry
    //    and terminates at 0x1008 (key 0x1006 + 2) with pred_target = 0x2000!
    let mut bc2 = BACBackwardCtrlBus::<1>::default();
    bc2.commit[0].squash = true;
    bc2.commit[0].mispredict = false;
    bc2.commit[0].pc = 0x1000;
    bc2.commit[0].bb_idx = Some(bb0);
    h.sim.tick_with(|| tick.call(bc2));
    // Resume and form the redirected window. The next edge exposes the FT.
    h.sim.tick();
    h.sim.tick();

    let head1 = h.ftq.borrow().peek_head(0).expect("BTB-hit FT in FTQ");
    assert_eq!(head1.start_pc, 0x1000);
    assert_eq!(head1.end_pc, 0x1008);
    assert_eq!(head1.term_kind, TermKind::Taken);
    assert!(head1.pred_target_valid);
    assert_eq!(head1.pred_target, 0x2000);
    assert_eq!(h.bac.borrow().state_bac_pc[0], 0x2000);

    // Replay the split instruction at the stale record's key. The repair port
    // refuses the clear, so only membership suppression can prevent a loop.
    let resteer = h.resteer_in.clone();
    h.sim.tick_with(|| {
        resteer.call(FetchResteerReq {
            tid: 0,
            next_pc: 0x1006,
            bb_idx: head1.ft_bb_idx,
            replay: true,
            clear_key: Some(0x1006),
        });
    });
    for _ in 0..3 {
        h.sim.tick();
    }
    let replay = h.ftq.borrow().peek_head(0).expect("replay FT in FTQ");
    assert_eq!(replay.start_pc, 0x1006);
    assert_eq!(replay.end_pc, 0x1020);
    assert_eq!(replay.term_kind, TermKind::NoTerminal);
    assert_eq!(replay.slots_valid, 0);

    bc2.commit[0].bb_idx = replay.ft_bb_idx;
    bc2.commit[0].pc = 0x1006;
    h.sim.tick_with(|| tick.call(bc2));
    for _ in 0..3 {
        h.sim.tick();
    }
    let revisit = h.ftq.borrow().peek_head(0).expect("revisited FT");
    assert_eq!(revisit.term_kind, TermKind::Taken);
    assert_eq!(revisit.pred_target, 0x2000);

    // Reset + FST trace smoke.
    let path = std::env::temp_dir().join("nova_bac_v2_trace.fst");
    h.sim.trace_fst(&path).expect("trace starts");
    h.sim.tick_reset();
    h.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
    let _ = &h.ftq_pop_in;
}

#[test]
#[should_panic(expected = "BAC Commit squash has no row anchor")]
fn test_bac_rejects_commit_squash_with_absent_anchor_even_when_row_zero_is_live() {
    let mut h = Harness::new(None);
    let tick = h.tick_in.clone();
    let spc = h.set_pc_in.clone();
    h.sim.tick_with(|| spc.call((0, 0x1000)));
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.ftq.borrow().peek_head(0).unwrap().ft_bb_idx, Some(0));

    let mut bc = BACBackwardCtrlBus::<1>::default();
    bc.commit[0].squash = true;
    bc.commit[0].pc = 0x2000;
    h.sim.tick_with(|| tick.call(bc));
}


#[test]
fn clear_states_cancels_a_companion_before_training_is_delivered() {
    let mut h = Harness::new(None);
    let set_pc = h.set_pc_in.clone();
    h.sim.tick_with(|| set_pc.call((0, 0x1000)));
    h.sim.tick();
    let anchor = h.ftq.borrow().peek_head(0).unwrap().ft_bb_idx.unwrap();

    let mut control = BACBackwardCtrlBus::<1>::default();
    control.commit[0].squash = true;
    control.commit[0].mispredict = true;
    control.commit[0].pc = 0x3000;
    control.commit[0].misp_pc = 0x1000;
    control.commit[0].branch_taken = true;
    control.commit[0].misp_branch_type = BranchType::DirectUncond;
    control.commit[0].misp_is_uncond = true;
    control.commit[0].misp_inst_size_bytes = 4;
    control.commit[0].bb_idx = Some(anchor);
    control.train_companion[0] = Some(BranchResolve {
        tid: 0,
        rob_idx: 0,
        alloc_no: 0,
        bb_idx: anchor,
        pc: 0x1000,
        inst_size: 1,
        taken: true,
        target: 0x3000,
        branch_type: BranchType::DirectUncond,
        is_uncond: true,
        mispredict: true,
    });
    let commit = h.tick_in.clone();
    h.sim.tick_with(|| commit.call(control));
    let clear = h.clear_in.clone();
    h.sim.tick_with(|| clear.call((0, 0x1000)));
    h.sim.tick();
    h.sim.tick();

    let reloaded = h.ftq.borrow().peek_head(0).expect("reloaded FT");
    assert_eq!(reloaded.start_pc, 0x1000);
    assert_eq!(reloaded.end_pc, 0x1020);
    assert_eq!(reloaded.term_kind, TermKind::NoTerminal);
    assert_eq!(reloaded.slots_valid, 0);
}

#[test]
fn missing_indirect_target_falls_through() {
    let mut h = Harness::new(Some(7));
    let tick = h.tick_in.clone();
    let spc = h.set_pc_in.clone();

    // Seed PC = 0x1000 -> FT0 [0x1000, 0x1020).
    h.sim.tick_with(|| spc.call((0, 0x1000)));
    h.sim.tick();
    h.sim.tick();
    let head0 = h.ftq.borrow().peek_head(0).expect("FT0 in FTQ");
    let bb0 = head0.ft_bb_idx.expect("bb_idx");

    // Install the indirect branch via the companion resolve. The harness has
    // the indirect target provider disabled.
    let mut bc = BACBackwardCtrlBus::<1>::default();
    bc.commit[0].squash = true;
    bc.commit[0].mispredict = true;
    bc.commit[0].misp_pc = 0x1004;
    bc.commit[0].pc = 0x0;
    bc.commit[0].branch_taken = true;
    bc.commit[0].misp_branch_type = BranchType::IndirectUncond;
    bc.commit[0].misp_is_uncond = true;
    bc.commit[0].misp_inst_size_bytes = 2;
    bc.commit[0].bb_idx = Some(bb0);
    bc.squash_alloc_no[0] = Some(4);
    bc.train_companion[0] = Some(BranchResolve {
        tid: 0,
        rob_idx: 4,
        alloc_no: 4,
        bb_idx: bb0,
        pc: 0x1004,
        inst_size: 0,
        taken: true,
        target: 0,
        branch_type: BranchType::IndirectUncond,
        is_uncond: true,
        mispredict: true,
    });
    h.sim.tick_with(|| tick.call(bc));
    h.sim.tick();

    // An indirect BTB hit supplies membership. A missing provider has no target.
    let mut bc2 = BACBackwardCtrlBus::<1>::default();
    bc2.commit[0].squash = true;
    bc2.commit[0].mispredict = false;
    bc2.commit[0].pc = 0x1000;
    bc2.commit[0].bb_idx = Some(bb0);
    h.sim.tick_with(|| tick.call(bc2));
    h.sim.tick();
    h.sim.tick();
    h.sim.tick();

    let head1 = h.ftq.borrow().peek_head(0).expect("FT1 in FTQ");
    assert_eq!(head1.term_kind, TermKind::NoTerminal);
    assert_eq!(head1.slots_valid, 1 << 2);
    assert!(!head1.pred_target_valid);
    assert_eq!(head1.pred_target, 0);
    assert_ne!(h.bac.borrow().state_bac_pc[0], 0);
}
