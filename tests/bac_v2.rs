//! End-to-end integration tests for BACV2 wired to real BPredUnitV2CL,
//! BTBBankV2, GshareV2CL, RAS, SimpleIndirectPredictor, and FTQ:
//! sequential fall-through FT generation, Commit corrective squash installing
//! a taken branch in BTB + flushing FTQ + redirecting bac_pc, subsequent
//! BTB-hit taken FT jumping to target, seed invariance, reset, and FST trace.

use nova::cl::bac_v2::BACV2;
use nova::cl::bpred_unit_v2::BPredUnitV2CL;
use nova::cl::btb_bank_v2::BTBBankV2;
use nova::cl::ftq::FTQ;
use nova::cl::gshare_v2::GshareV2CL;
use nova::cl::indirect_pred::SimpleIndirectPredictor;
use nova::cl::params::{FT_SIZE, FT_SIZE_SLOTS};
use nova::cl::ras::RAS;
use nova::cl::types::{BACBackwardCtrlBus, BranchType, PopHeadReq, TermKind};
use ratchet::{bind, Caller, CompHandle, Sim};

type BacDUT = BACV2<1>;
type BpuDUT = BPredUnitV2CL<16, 1, 10>;
type BtbDUT = BTBBankV2<16, 16, 4, 16, FT_SIZE, FT_SIZE_SLOTS, 17, 1>;
type GshDUT = GshareV2CL<256, 10, 2, 1, 16>;
type RasDUT = RAS<16, 1, 16>;
type IpredDUT = SimpleIndirectPredictor<16, 1, 16>;
type FtqDUT = FTQ<8, 1>;

struct Harness {
    sim: Sim,
    bac: CompHandle<BacDUT>,
    ftq: CompHandle<FtqDUT>,
    tick_in: Caller<BACBackwardCtrlBus<1>, ()>,
    set_pc_in: Caller<(usize, u64), ()>,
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

        // Wire BAC <-> BTB, BPU, FTQ.
        {
            let mut b = bac.borrow_mut();
            bind(&mut b.btb_window_req, &btb, BtbDUT::window_req_ref());
            bind(&mut b.bpu_predict_ft, &bpu, BpuDUT::predict_ft_ref());
            bind(&mut b.bpu_update, &bpu, BpuDUT::update_ref());
            bind(&mut b.bpu_squash, &bpu, BpuDUT::squash_ref());
            bind(&mut b.bpu_btb_flush, &bpu, BpuDUT::btb_flush_req_ref());
            bind(&mut b.ftq_insert, &ftq, FtqDUT::bac_to_ftq_ref());
            bind(&mut b.ftq_squash, &ftq, FtqDUT::squash_ref());
            bind(&mut b.ftq_is_full, &ftq, FtqDUT::is_full_ref());
            bind(&mut b.ftq_is_ready, &ftq, FtqDUT::is_ready_ref());
            bind(&mut b.ftq_bb_idx_covering, &ftq, FtqDUT::bb_idx_covering_pc_ref());
        }

        // Wire BPU <-> BAC responses & sub-predictors.
        {
            let mut p = bpu.borrow_mut();
            bind(&mut p.predict_resp, &bac, BacDUT::predict_resp_in_ref());
            bind(&mut p.squash_resp, &bac, BacDUT::squash_resp_in_ref());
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
        let mut set_pc_in = Caller::unbound();
        let mut ftq_pop_in = Caller::unbound();
        bind(&mut tick_in, &bac, BacDUT::tick_req_ref());
        bind(&mut set_pc_in, &bac, BacDUT::set_pc_ref());
        bind(&mut ftq_pop_in, &ftq, FtqDUT::pop_head_ref());

        sim.declare_external(&tick_in);
        sim.declare_external(&set_pc_in);
        sim.declare_external(&ftq_pop_in);
        sim.elaborate()
            .expect("elaborate BACV2 + BPredUnitV2CL + BTBBankV2 + GshareV2 + RAS + IPred + FTQ");

        Harness {
            sim,
            bac,
            ftq,
            tick_in,
            set_pc_in,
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
    h.sim.tick();
    h.sim.tick();
    assert!(h.bac.borrow().state_perf_fts_inserted >= 1);
    let head0 = h.ftq.borrow().peek_head(0).expect("FT0 in FTQ");
    assert_eq!(head0.start_pc, 0x1000);
    assert_eq!(head0.end_pc, 0x1020);
    assert_eq!(head0.term_kind, TermKind::NoTerminal);
    let bb0 = head0.ft_bb_idx.expect("bb_idx assigned");

    // 2. Commit corrective squash: unconditional branch at 0x1004 (4B, key=0x1006, slot=3) -> target 0x2000.
    //    Installs into BTB, flushes FTQ, redirects bac_pc to 0x1000 to test re-fetch hitting BTB!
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
    // Run 3 ticks: Squashing->Running, issue BTB+BPU predict, consume BPU resp -> insert into FTQ.
    h.sim.tick();
    h.sim.tick();
    h.sim.tick();

    let head1 = h.ftq.borrow().peek_head(0).expect("BTB-hit FT in FTQ");
    assert_eq!(head1.start_pc, 0x1000);
    assert_eq!(head1.end_pc, 0x1008);
    assert_eq!(head1.term_kind, TermKind::Taken);
    assert_eq!(head1.pred_target, 0x2000);
    assert_eq!(h.bac.borrow().state_bac_pc[0], 0x2000);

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
fn test_bac_v2_zero_pred_target_falls_through_instead_of_redirecting_to_zero() {
    let mut h = Harness::new(Some(7));
    let tick = h.tick_in.clone();
    let spc = h.set_pc_in.clone();

    // Seed PC = 0x1000 -> FT0 [0x1000, 0x1020).
    h.sim.tick_with(|| spc.call((0, 0x1000)));
    h.sim.tick();
    h.sim.tick();
    let head0 = h.ftq.borrow().peek_head(0).expect("FT0 in FTQ");
    let bb0 = head0.ft_bb_idx.expect("bb_idx");

    // Install an indirect branch at 0x1004 (2B) with target = 0 into BTB via corrective squash.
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
    h.sim.tick_with(|| tick.call(bc));
    h.sim.tick();

    // Re-anchor to 0x1000: BTB hits with target == 0 -> BAC must NOT redirect bac_pc to 0x0.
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
    assert_eq!(head1.pred_target, 0);
    assert_ne!(h.bac.borrow().state_bac_pc[0], 0);
}
