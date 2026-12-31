//! End-to-end multi-cycle BPU + BAC + WindowTransport integration tests (B8, B9, §6.6).

use nova::cl::bac_v2::BACV2;
use nova::cl::bpred_unit_v2::transport::WindowTransport;
use nova::cl::bpred_unit_v2::{BPredConfig, BPredUnitV2CL, CPredEngine};
use nova::cl::btb_bank_v2::BTBBankV2;
use nova::cl::btb_v2::BTBTargetedClearPair;
use nova::cl::ftq::FTQ;
use nova::cl::gshare_v2::GshareV2CL;
use nova::cl::indirect_pred::SimpleIndirectPredictor;
use nova::cl::params::{FT_SIZE, FT_SIZE_SLOTS};
use nova::cl::ras::RAS;
use nova::cl::types::{
    BTBWindowResp, BranchType, CPredFillReqV2, TermKind,
};
use ratchet::{bind, Caller, CompHandle, Sim};

type BacT = BACV2<1, false, false>;
type BpuT = BPredUnitV2CL<16, 1, 10, false>;
type TransportT = WindowTransport<1, 2>;
type BtbL1T = BTBBankV2<16, 16, 4, 16, FT_SIZE, FT_SIZE_SLOTS, 17, 1>;
type BtbL2T = BTBBankV2<64, 64, 4, 16, FT_SIZE, FT_SIZE_SLOTS, 17, 1>;
type GshL1T = GshareV2CL<256, 10, 2, 1, 16, 16, false, 2>;
type GshL2T = GshareV2CL<256, 10, 2, 1, 16, 32, true, 4>;
type RasT = RAS<16, 1, 16>;
type IpredT = SimpleIndirectPredictor<16, 1, 16>;
type FtqT = FTQ<4, 1, 1>;

struct MultiCycleRig {
    bac: CompHandle<BacT>,
    bpu: CompHandle<BpuT>,
    transport: CompHandle<TransportT>,
    btb_l1: CompHandle<BtbL1T>,
    btb_l2: CompHandle<BtbL2T>,
    gsh_l1: CompHandle<GshL1T>,
    gsh_l2: CompHandle<GshL2T>,
    ftq: CompHandle<FtqT>,
    seed_pc: Caller<(usize, u64), ()>,
    l2_btb_seed: Caller<BTBWindowResp<FT_SIZE_SLOTS>, ()>,
    l2_cpred_seed: Caller<CPredFillReqV2, ()>,
}

fn build_rig(sim: &mut Sim) -> MultiCycleRig {
    let bac = sim.add_named("bac", BacT::construct_multi_cycle());
    let bpu = sim.add_named(
        "bpu",
        BpuT::construct_with_config(BPredConfig {
            l2_enable: true,
            predict_latency: 2,
            ..BPredConfig::default()
        }),
    );
    let transport = sim.add_named("transport", TransportT::construct());
    let btb_l1 = sim.add_named("btb_l1", BtbL1T::construct(0));
    let btb_l2 = sim.add_named("btb_l2", BtbL2T::construct(0));
    let clear_pair = BTBTargetedClearPair::build(
        sim,
        "btb_clear_pair",
        &[btb_l1.clone()],
        &[btb_l2.clone()],
    );
    let gsh_l1 = sim.add_named("gsh_l1", GshL1T::construct());
    let gsh_l2 = sim.add_named("gsh_l2", GshL2T::construct());
    let ras = sim.add_named("ras", RasT::construct());
    let ipred = sim.add_named("ipred", IpredT::construct_default());
    let ftq = sim.add_named("ftq", FtqT::construct());

    {
        let mut b = bac.borrow_mut();
        bind(&mut b.bpu_predict_ft, &bpu, BpuT::predict_ft_ref());
        bind(&mut b.bpu_predict_ft_accept[0], &bpu, BpuT::predict_ft_accept_ref());
        bind(&mut b.bpu_finalized_record[0], &transport, TransportT::finalized_record_ref());
        bind(&mut b.bpu_consume_finalized[0], &transport, TransportT::consume_finalized_ref());
        bind(&mut b.bpu_retry_pending[0], &transport, TransportT::retry_pending_ref());
        bind(&mut b.bpu_void_inflight[0], &bpu, BpuT::void_inflight_ref());
        bind(&mut b.bpu_notify_ftq_full[0], &bpu, BpuT::notify_ftq_full_ref());
        bind(&mut b.bpu_update, &bpu, BpuT::update_ref());
        bind(&mut b.bpu_squash, &bpu, BpuT::squash_ref());
        bind(&mut b.bpu_is_reachable, &bpu, BpuT::is_reachable_ref());
        bind(&mut b.bpu_resolve[0], &bpu, BpuT::resolve_ref(0));
        bind(&mut b.bpu_train_filter, &bpu, BpuT::train_filter_ref());
        bind(&mut b.bpu_released_rows, &bpu, BpuT::released_rows_ref());
        bind(&mut b.bpu_btb_flush, &bpu, BpuT::btb_flush_req_ref());
        bind(&mut b.btb_clear_req, &clear_pair, BTBTargetedClearPair::clear_req_ref());
        bind(&mut b.ftq_insert, &ftq, FtqT::bac_to_ftq_ref());
        bind(&mut b.ftq_squash, &ftq, FtqT::squash_ref());
        bind(&mut b.ftq_reset_state, &ftq, FtqT::reset_state_ref());
        bind(&mut b.ftq_is_full, &ftq, FtqT::is_full_ref());
        bind(&mut b.ftq_window_space, &ftq, FtqT::window_space_ref());
        bind(&mut b.ftq_window_capacity[0], &ftq, FtqT::window_capacity_ref());
        bind(&mut b.ftq_early_insert_pair[0], &ftq, FtqT::early_insert_pair_ref());
        bind(&mut b.ftq_confirm_ft[0], &ftq, FtqT::confirm_ft_ref());
        bind(&mut b.ftq_override_ft[0], &ftq, FtqT::override_ft_ref());
        bind(&mut b.ftq_retry_ft[0], &ftq, FtqT::retry_ft_ref());
        bind(&mut b.ftq_is_ready, &ftq, FtqT::is_ready_ref());
        bind(&mut b.ftq_bb_idx_covering, &ftq, FtqT::bb_idx_covering_pc_ref());
    }

    {
        let mut p = bpu.borrow_mut();
        bind(&mut p.predict_resp, &bac, BacT::predict_resp_in_ref());
        bind(&mut p.squash_resp, &bac, BacT::squash_resp_in_ref());
        bind(&mut p.btb_window_req, &btb_l1, BtbL1T::fixed_window_req_ref());
        bind(&mut p.btb_update, &btb_l1, BtbL1T::update_req_ref());
        bind(&mut p.btb_flush, &btb_l1, BtbL1T::flush_req_ref());
        bind(&mut p.cpred_batch_lookup, &gsh_l1, GshL1T::batch_lookup_req_ref());
        bind(&mut p.cpred_update_hist, &gsh_l1, GshL1T::update_hist_req_ref());
        bind(&mut p.cpred_train, &gsh_l1, GshL1T::train_req_ref());
        bind(&mut p.cpred_set_ghr, &gsh_l1, GshL1T::set_ghr_req_ref());
        bind(&mut p.cpred_squash_to, &gsh_l1, GshL1T::squash_to_req_ref());
        bind(&mut p.cpred_chkpt_alloc, &gsh_l1, GshL1T::chkpt_alloc_ref());
        bind(&mut p.cpred_release_head, &gsh_l1, GshL1T::release_head_req_ref());
        bind(&mut p.cpred_curr_ghr, &gsh_l1, GshL1T::curr_ghr_ref());
        bind(&mut p.cpred_chkpt_ghr, &gsh_l1, GshL1T::chkpt_ghr_at_ref());
        bind(&mut p.ras_push, &ras, RasT::push_req_ref());
        bind(&mut p.ras_pop, &ras, RasT::pop_req_ref());
        bind(&mut p.ras_squash_to, &ras, RasT::squash_to_req_ref());
        bind(&mut p.ras_commit, &ras, RasT::commit_req_ref());
        bind(&mut p.ipred_lookup, &ipred, IpredT::lookup_req_ref());
        bind(&mut p.ipred_spec_update, &ipred, IpredT::spec_update_req_ref());
        bind(&mut p.ipred_correct, &ipred, IpredT::correct_req_ref());
        bind(&mut p.ipred_squash_to, &ipred, IpredT::squash_to_req_ref());
        bind(&mut p.ipred_commit, &ipred, IpredT::commit_req_ref());

        // Multi-cycle L2 ports
        bind(&mut p.predict_provisional[0], &bac, BacT::predict_provisional_in_ref());
        bind(&mut p.l2_transport_accept[0], &transport, TransportT::accept_ref());
        bind(&mut p.l2_transport_due[0], &transport, TransportT::due_head_ref());
        bind(&mut p.l2_transport_can_finalize[0], &transport, TransportT::can_finalize_ref());
        bind(&mut p.l2_transport_finalize[0], &transport, TransportT::finalize_ref());
        bind(&mut p.l2_transport_retry[0], &transport, TransportT::retry_after_repair_ref());
        bind(&mut p.l2_transport_void[0], &transport, TransportT::void_inflight_ref());
        bind(&mut p.btb_fill[0], &btb_l1, BtbL1T::fill_req_ref());
        bind(&mut p.btb_l2_window_req[0], &btb_l2, BtbL2T::window_req_ref());
        bind(&mut p.btb_l2_update[0], &btb_l2, BtbL2T::update_req_ref());
        bind(&mut p.btb_l2_flush[0], &btb_l2, BtbL2T::flush_req_ref());
        bind(&mut p.cpred_fill[0], &gsh_l1, GshL1T::fill_req_ref());
        bind(&mut p.cpred_advance_front[0], &gsh_l1, GshL1T::advance_front_req_ref());
        bind(&mut p.cpred_retry_restore[0], &gsh_l1, GshL1T::retry_restore_req_ref());
        bind(&mut p.cpred_l2_window_at[0], &gsh_l2, GshL2T::window_at_ref());
        bind(&mut p.cpred_l2_train[0], &gsh_l2, GshL2T::train_req_ref());
        bind(&mut p.cpred_l2_chkpt_alloc[0], &gsh_l2, GshL2T::chkpt_alloc_ref());
        bind(&mut p.cpred_l2_squash_to[0], &gsh_l2, GshL2T::squash_to_req_ref());
        bind(&mut p.cpred_l2_release_head[0], &gsh_l2, GshL2T::release_head_req_ref());
        bind(&mut p.ras_forward_return[0], &ras, RasT::forward_return_ref());
        bind(&mut p.ras_enqueue_pending[0], &ras, RasT::enqueue_pending_effect_ref());
        bind(&mut p.ras_finalize_pending[0], &ras, RasT::finalize_pending_effect_ref());
        bind(&mut p.ras_cancel_pending[0], &ras, RasT::cancel_pending_from_ref());
        bind(&mut p.ipred_peek_lookup[0], &ipred, IpredT::peek_lookup_ref());
    }

    let mut seed_pc = Caller::unbound();
    let mut l2_btb_seed = Caller::unbound();
    let mut l2_cpred_seed = Caller::unbound();
    bind(&mut seed_pc, &bac, BacT::set_pc_ref());
    bind(&mut l2_btb_seed, &btb_l2, BtbL2T::fill_req_ref());
    bind(&mut l2_cpred_seed, &gsh_l2, GshL2T::fill_req_ref());
    sim.declare_external(&seed_pc);
    sim.declare_external(&l2_btb_seed);
    sim.declare_external(&l2_cpred_seed);
    sim.elaborate().expect("elaborate multi-cycle BPU + BAC + WindowTransport");

    MultiCycleRig {
        bac,
        bpu,
        transport,
        btb_l1,
        btb_l2,
        gsh_l1,
        gsh_l2,
        ftq,
        seed_pc,
        l2_btb_seed,
        l2_cpred_seed,
    }
}

#[test]
fn b9_config_validation_accepts_valid_and_rejects_invalid_combinations() {
    BPredConfig::default().validate::<1>();
    BPredConfig {
        l2_enable: true,
        predict_latency: 4,
        cpred_type: CPredEngine::Bimodal,
        cpred_l2_type: CPredEngine::Tage,
        ..BPredConfig::default()
    }
    .validate::<2>();

    assert!(std::panic::catch_unwind(|| {
        BPredConfig {
            l2_enable: false,
            predict_latency: 4,
            cpred_l2_type: CPredEngine::Tage,
            ..BPredConfig::default()
        }
        .validate::<1>();
    })
    .is_err());

    assert!(std::panic::catch_unwind(|| {
        BPredConfig {
            l2_enable: true,
            predict_latency: 2,
            cpred_l2_type: CPredEngine::Tage,
            ..BPredConfig::default()
        }
        .validate::<1>();
    })
    .is_err());

    assert!(std::panic::catch_unwind(|| {
        BPredConfig {
            cpred_type: CPredEngine::Tage,
            ..BPredConfig::default()
        }
        .validate::<1>();
    })
    .is_err());

    assert!(std::panic::catch_unwind(|| {
        BPredConfig {
            train_buf_depth: 0,
            ..BPredConfig::default()
        }
        .validate::<1>();
    })
    .is_err());
}

#[test]
fn multi_cycle_l2_abstention_finalizes_in_order_and_inserts_into_ftq() {
    let mut sim = Sim::new();
    let rig = build_rig(&mut sim);

    sim.tick_with(|| rig.seed_pc.call((0, 0x1000)));
    for _ in 0..8 {
        sim.tick();
    }

    let t = rig.transport.borrow();
    assert!(t.finalize_count.get() >= 2, "expected finalized windows, got {}", t.finalize_count.get());
    assert_eq!(t.retry_total.get(), 0);
    assert_eq!(t.l2_abstain_fallback.get(), t.finalize_count.get());
    assert_eq!(t.triple_compared.get() + t.l2_abstain_fallback.get(), t.finalize_count.get() + t.retry_total.get());

    let head = rig.ftq.borrow().peek_head(0).expect("FTQ head present");
    assert_eq!(head.start_pc, 0x1000);
    assert_eq!(head.end_pc, 0x1020);
    assert_eq!(head.term_kind, TermKind::NoTerminal);
    assert_eq!(head.ft_bb_idx, Some(0));
    assert!(rig.bac.borrow().state_bac_pc[0] >= 0x1040);
}

#[test]
fn multi_cycle_l2_mismatch_repairs_l1_btb_and_cpred_then_finalizes_on_retry() {
    let mut sim = Sim::new();
    let rig = build_rig(&mut sim);

    // Seed L2 BTB with a DirectCond branch at key 0x1004 -> 0x2000 and L2 Gshare strongly taken (3).
    // L1 BTB and L1 Gshare remain empty, forcing a Stage 1 fall-through vs L2 taken mismatch.
    let mut win = nova::cl::types::BTBWindowResp {
        window_base: 0x1000,
        records: [nova::cl::types::BTB_WINDOW_REC_EMPTY; FT_SIZE_SLOTS],
        count: 1,
    };
    win.records[0] = nova::cl::types::BTBWindowRecord {
        valid: true,
        offset: 2, // 0x1000 + 2*2 = 0x1004
        br_type: BranchType::DirectCond,
        target: 0x2000,
        is_call: false,
        is_return: false,
        is_indirect: false,
        is_uncond: false,
    };
    sim.tick_with(|| {
        rig.l2_btb_seed.call(win);
        rig.l2_cpred_seed.call(CPredFillReqV2 {
            key: 0x1004,
            value: 3,
            ghr: 0,
        });
    });

    // Start BAC at 0x1000 and run until the retried window finalizes and enters FTQ.
    sim.tick_with(|| rig.seed_pc.call((0, 0x1000)));
    for _ in 0..12 {
        sim.tick();
    }

    let t = rig.transport.borrow();
    assert_eq!(t.retry_total.get(), 1, "expected exactly one L2 mismatch retry");
    assert!(t.triple_compared.get() >= 2, "expected mismatch + post-repair match comparisons");
    assert_eq!(t.triple_compared.get() + t.l2_abstain_fallback.get(), t.finalize_count.get() + t.retry_total.get());

    // Verify L2 remained intact and both mandatory L1 repairs landed.
    assert_eq!(rig.btb_l2.borrow().committed_window(0x1000).count, 1);
    let l1_win = rig.btb_l1.borrow().committed_window(0x1000);
    assert_eq!(l1_win.count, 1);
    assert_eq!(l1_win.records[0].target, 0x2000);
    assert!(rig.gsh_l1.borrow().perf.get().cpred_fills >= 1);

    // Verify BAC consumed the retry and finalized the taken branch into FTQ.
    assert_eq!(rig.bac.borrow().retry_consumed.get(), 1);
    let head = rig.ftq.borrow().peek_head(0).expect("finalized FTQ head");
    assert_eq!(head.start_pc, 0x1000);
    assert_eq!(head.end_pc, 0x1006);
    assert_eq!(head.term_kind, TermKind::Taken);
    assert_eq!(head.pred_target, 0x2000);
    assert_eq!(head.term_slot, Some(2));
    assert!(rig.bac.borrow().state_bac_pc[0] >= 0x2000);

    // Verify L1 and L2 checkpoints allocated in lockstep.
    assert!(rig.gsh_l1.borrow().ckpt_count[0] >= 1);
    assert_eq!(rig.gsh_l1.borrow().ckpt_count[0], rig.gsh_l2.borrow().ckpt_count[0]);
    assert!(rig.bpu.borrow().state_perf_predicts.get() >= 1);
}


#[test]
fn multi_cycle_bimodal_l1_l2_mismatch_repairs_and_finalizes() {
    use nova::cl::bimodal_v2::BimodalV2CL;
    type BimL1T = BimodalV2CL<256, 2, 1, 16, 16, false, 2>;
    type BimL2T = BimodalV2CL<256, 2, 1, 16, 32, true, 4>;

    let mut sim = Sim::new();
    let bac = sim.add_named("bac", BacT::construct_multi_cycle());
    let bpu = sim.add_named(
        "bpu",
        BpuT::construct_with_config(BPredConfig {
            l2_enable: true,
            predict_latency: 2,
            cpred_type: CPredEngine::Bimodal,
            cpred_l2_type: CPredEngine::Bimodal,
            ..BPredConfig::default()
        }),
    );
    let transport = sim.add_named("transport", TransportT::construct());
    let btb_l1 = sim.add_named("btb_l1", BtbL1T::construct(0));
    let btb_l2 = sim.add_named("btb_l2", BtbL2T::construct(0));
    let clear_pair = BTBTargetedClearPair::build(
        &mut sim,
        "btb_clear_pair",
        &[btb_l1.clone()],
        &[btb_l2.clone()],
    );
    let bim_l1 = sim.add_named("bim_l1", BimL1T::construct());
    let bim_l2 = sim.add_named("bim_l2", BimL2T::construct());
    let ras = sim.add_named("ras", RasT::construct());
    let ipred = sim.add_named("ipred", IpredT::construct_default());
    let ftq = sim.add_named("ftq", FtqT::construct());

    {
        let mut b = bac.borrow_mut();
        bind(&mut b.bpu_predict_ft, &bpu, BpuT::predict_ft_ref());
        bind(&mut b.bpu_predict_ft_accept[0], &bpu, BpuT::predict_ft_accept_ref());
        bind(&mut b.bpu_finalized_record[0], &transport, TransportT::finalized_record_ref());
        bind(&mut b.bpu_consume_finalized[0], &transport, TransportT::consume_finalized_ref());
        bind(&mut b.bpu_retry_pending[0], &transport, TransportT::retry_pending_ref());
        bind(&mut b.bpu_void_inflight[0], &bpu, BpuT::void_inflight_ref());
        bind(&mut b.bpu_notify_ftq_full[0], &bpu, BpuT::notify_ftq_full_ref());
        bind(&mut b.bpu_update, &bpu, BpuT::update_ref());
        bind(&mut b.bpu_squash, &bpu, BpuT::squash_ref());
        bind(&mut b.bpu_is_reachable, &bpu, BpuT::is_reachable_ref());
        bind(&mut b.bpu_resolve[0], &bpu, BpuT::resolve_ref(0));
        bind(&mut b.bpu_train_filter, &bpu, BpuT::train_filter_ref());
        bind(&mut b.bpu_released_rows, &bpu, BpuT::released_rows_ref());
        bind(&mut b.bpu_btb_flush, &bpu, BpuT::btb_flush_req_ref());
        bind(&mut b.btb_clear_req, &clear_pair, BTBTargetedClearPair::clear_req_ref());
        bind(&mut b.ftq_insert, &ftq, FtqT::bac_to_ftq_ref());
        bind(&mut b.ftq_squash, &ftq, FtqT::squash_ref());
        bind(&mut b.ftq_reset_state, &ftq, FtqT::reset_state_ref());
        bind(&mut b.ftq_is_full, &ftq, FtqT::is_full_ref());
        bind(&mut b.ftq_window_space, &ftq, FtqT::window_space_ref());
        bind(&mut b.ftq_window_capacity[0], &ftq, FtqT::window_capacity_ref());
        bind(&mut b.ftq_early_insert_pair[0], &ftq, FtqT::early_insert_pair_ref());
        bind(&mut b.ftq_confirm_ft[0], &ftq, FtqT::confirm_ft_ref());
        bind(&mut b.ftq_override_ft[0], &ftq, FtqT::override_ft_ref());
        bind(&mut b.ftq_retry_ft[0], &ftq, FtqT::retry_ft_ref());
        bind(&mut b.ftq_is_ready, &ftq, FtqT::is_ready_ref());
        bind(&mut b.ftq_bb_idx_covering, &ftq, FtqT::bb_idx_covering_pc_ref());
    }
    {
        let mut p = bpu.borrow_mut();
        bind(&mut p.predict_resp, &bac, BacT::predict_resp_in_ref());
        bind(&mut p.squash_resp, &bac, BacT::squash_resp_in_ref());
        bind(&mut p.btb_window_req, &btb_l1, BtbL1T::fixed_window_req_ref());
        bind(&mut p.btb_update, &btb_l1, BtbL1T::update_req_ref());
        bind(&mut p.btb_flush, &btb_l1, BtbL1T::flush_req_ref());
        bind(&mut p.cpred_batch_lookup, &bim_l1, BimL1T::batch_lookup_req_ref());
        bind(&mut p.cpred_update_hist, &bim_l1, BimL1T::update_hist_req_ref());
        bind(&mut p.cpred_train, &bim_l1, BimL1T::train_req_ref());
        bind(&mut p.cpred_set_ghr, &bim_l1, BimL1T::set_ghr_req_ref());
        bind(&mut p.cpred_squash_to, &bim_l1, BimL1T::squash_to_req_ref());
        bind(&mut p.cpred_chkpt_alloc, &bim_l1, BimL1T::chkpt_alloc_ref());
        bind(&mut p.cpred_release_head, &bim_l1, BimL1T::release_head_req_ref());
        bind(&mut p.cpred_curr_ghr, &bim_l1, BimL1T::curr_ghr_ref());
        bind(&mut p.cpred_chkpt_ghr, &bim_l1, BimL1T::chkpt_ghr_at_ref());
        bind(&mut p.ras_push, &ras, RasT::push_req_ref());
        bind(&mut p.ras_pop, &ras, RasT::pop_req_ref());
        bind(&mut p.ras_squash_to, &ras, RasT::squash_to_req_ref());
        bind(&mut p.ras_commit, &ras, RasT::commit_req_ref());
        bind(&mut p.ipred_lookup, &ipred, IpredT::lookup_req_ref());
        bind(&mut p.ipred_spec_update, &ipred, IpredT::spec_update_req_ref());
        bind(&mut p.ipred_correct, &ipred, IpredT::correct_req_ref());
        bind(&mut p.ipred_squash_to, &ipred, IpredT::squash_to_req_ref());
        bind(&mut p.ipred_commit, &ipred, IpredT::commit_req_ref());
        bind(&mut p.predict_provisional[0], &bac, BacT::predict_provisional_in_ref());
        bind(&mut p.l2_transport_accept[0], &transport, TransportT::accept_ref());
        bind(&mut p.l2_transport_due[0], &transport, TransportT::due_head_ref());
        bind(&mut p.l2_transport_can_finalize[0], &transport, TransportT::can_finalize_ref());
        bind(&mut p.l2_transport_finalize[0], &transport, TransportT::finalize_ref());
        bind(&mut p.l2_transport_retry[0], &transport, TransportT::retry_after_repair_ref());
        bind(&mut p.l2_transport_void[0], &transport, TransportT::void_inflight_ref());
        bind(&mut p.btb_fill[0], &btb_l1, BtbL1T::fill_req_ref());
        bind(&mut p.btb_l2_window_req[0], &btb_l2, BtbL2T::window_req_ref());
        bind(&mut p.btb_l2_update[0], &btb_l2, BtbL2T::update_req_ref());
        bind(&mut p.btb_l2_flush[0], &btb_l2, BtbL2T::flush_req_ref());
        bind(&mut p.cpred_fill[0], &bim_l1, BimL1T::fill_req_ref());
        bind(&mut p.cpred_advance_front[0], &bim_l1, BimL1T::advance_front_req_ref());
        bind(&mut p.cpred_retry_restore[0], &bim_l1, BimL1T::retry_restore_req_ref());
        bind(&mut p.cpred_l2_window_at[0], &bim_l2, BimL2T::window_at_ref());
        bind(&mut p.cpred_l2_train[0], &bim_l2, BimL2T::train_req_ref());
        bind(&mut p.cpred_l2_chkpt_alloc[0], &bim_l2, BimL2T::chkpt_alloc_ref());
        bind(&mut p.cpred_l2_squash_to[0], &bim_l2, BimL2T::squash_to_req_ref());
        bind(&mut p.cpred_l2_release_head[0], &bim_l2, BimL2T::release_head_req_ref());
        bind(&mut p.ras_forward_return[0], &ras, RasT::forward_return_ref());
        bind(&mut p.ras_enqueue_pending[0], &ras, RasT::enqueue_pending_effect_ref());
        bind(&mut p.ras_finalize_pending[0], &ras, RasT::finalize_pending_effect_ref());
        bind(&mut p.ras_cancel_pending[0], &ras, RasT::cancel_pending_from_ref());
        bind(&mut p.ipred_peek_lookup[0], &ipred, IpredT::peek_lookup_ref());
    }

    let mut seed_pc = Caller::unbound();
    let mut l2_btb_seed = Caller::unbound();
    let mut l2_cpred_seed = Caller::unbound();
    bind(&mut seed_pc, &bac, BacT::set_pc_ref());
    bind(&mut l2_btb_seed, &btb_l2, BtbL2T::fill_req_ref());
    bind(&mut l2_cpred_seed, &bim_l2, BimL2T::fill_req_ref());
    sim.declare_external(&seed_pc);
    sim.declare_external(&l2_btb_seed);
    sim.declare_external(&l2_cpred_seed);
    sim.elaborate().expect("elaborate bimodal L1+L2 multi-cycle BPU");

    let mut win = BTBWindowResp {
        window_base: 0x1000,
        records: [nova::cl::types::BTB_WINDOW_REC_EMPTY; FT_SIZE_SLOTS],
        count: 1,
    };
    win.records[0] = nova::cl::types::BTBWindowRecord {
        valid: true,
        offset: 4, // 0x1008
        br_type: BranchType::DirectCond,
        target: 0x3000,
        is_call: false,
        is_return: false,
        is_indirect: false,
        is_uncond: false,
    };
    sim.tick_with(|| {
        l2_btb_seed.call(win);
        l2_cpred_seed.call(CPredFillReqV2 { key: 0x1008, value: 3, ghr: 0 });
    });
    sim.tick_with(|| seed_pc.call((0, 0x1000)));
    for _ in 0..12 {
        sim.tick();
    }

    assert_eq!(transport.borrow().retry_total.get(), 1);
    assert!(bim_l1.borrow().perf.get().cpred_fills >= 1);
    let head = ftq.borrow().peek_head(0).expect("finalized bimodal head");
    assert_eq!(head.term_kind, TermKind::Taken);
    assert_eq!(head.pred_target, 0x3000);
    assert_eq!(head.term_slot, Some(4));
}

#[test]
fn multi_cycle_tage_l2_latency4_mismatch_repairs_and_finalizes() {
    use nova::cl::tage_v2::TageV2CL;
    type Transport4 = WindowTransport<1, 4>;
    type TageT = TageV2CL<4>;

    let mut sim = Sim::new();
    let bac = sim.add_named("bac", BacT::construct_multi_cycle_with_latency(4));
    let bpu = sim.add_named(
        "bpu",
        BpuT::construct_with_config(BPredConfig {
            l2_enable: true,
            predict_latency: 4,
            cpred_type: CPredEngine::Gshare,
            cpred_l2_type: CPredEngine::Tage,
            ..BPredConfig::default()
        }),
    );
    let transport = sim.add_named("transport", Transport4::construct());
    let btb_l1 = sim.add_named("btb_l1", BtbL1T::construct(0));
    let btb_l2 = sim.add_named("btb_l2", BtbL2T::construct(0));
    let clear_pair = BTBTargetedClearPair::build(
        &mut sim,
        "btb_clear_pair",
        &[btb_l1.clone()],
        &[btb_l2.clone()],
    );
    let gsh_l1 = sim.add_named("gsh_l1", GshL1T::construct());
    let tage_l2 = sim.add_named("tage_l2", TageT::construct());
    let ras = sim.add_named("ras", RasT::construct());
    let ipred = sim.add_named("ipred", IpredT::construct_default());
    let ftq = sim.add_named("ftq", FtqT::construct());

    {
        let mut b = bac.borrow_mut();
        bind(&mut b.bpu_predict_ft, &bpu, BpuT::predict_ft_ref());
        bind(&mut b.bpu_predict_ft_accept[0], &bpu, BpuT::predict_ft_accept_ref());
        bind(&mut b.bpu_finalized_record[0], &transport, Transport4::finalized_record_ref());
        bind(&mut b.bpu_consume_finalized[0], &transport, Transport4::consume_finalized_ref());
        bind(&mut b.bpu_retry_pending[0], &transport, Transport4::retry_pending_ref());
        bind(&mut b.bpu_void_inflight[0], &bpu, BpuT::void_inflight_ref());
        bind(&mut b.bpu_notify_ftq_full[0], &bpu, BpuT::notify_ftq_full_ref());
        bind(&mut b.bpu_update, &bpu, BpuT::update_ref());
        bind(&mut b.bpu_squash, &bpu, BpuT::squash_ref());
        bind(&mut b.bpu_is_reachable, &bpu, BpuT::is_reachable_ref());
        bind(&mut b.bpu_resolve[0], &bpu, BpuT::resolve_ref(0));
        bind(&mut b.bpu_train_filter, &bpu, BpuT::train_filter_ref());
        bind(&mut b.bpu_released_rows, &bpu, BpuT::released_rows_ref());
        bind(&mut b.bpu_btb_flush, &bpu, BpuT::btb_flush_req_ref());
        bind(&mut b.btb_clear_req, &clear_pair, BTBTargetedClearPair::clear_req_ref());
        bind(&mut b.ftq_insert, &ftq, FtqT::bac_to_ftq_ref());
        bind(&mut b.ftq_squash, &ftq, FtqT::squash_ref());
        bind(&mut b.ftq_reset_state, &ftq, FtqT::reset_state_ref());
        bind(&mut b.ftq_is_full, &ftq, FtqT::is_full_ref());
        bind(&mut b.ftq_window_space, &ftq, FtqT::window_space_ref());
        bind(&mut b.ftq_window_capacity[0], &ftq, FtqT::window_capacity_ref());
        bind(&mut b.ftq_early_insert_pair[0], &ftq, FtqT::early_insert_pair_ref());
        bind(&mut b.ftq_confirm_ft[0], &ftq, FtqT::confirm_ft_ref());
        bind(&mut b.ftq_override_ft[0], &ftq, FtqT::override_ft_ref());
        bind(&mut b.ftq_retry_ft[0], &ftq, FtqT::retry_ft_ref());
        bind(&mut b.ftq_is_ready, &ftq, FtqT::is_ready_ref());
        bind(&mut b.ftq_bb_idx_covering, &ftq, FtqT::bb_idx_covering_pc_ref());
    }
    {
        let mut p = bpu.borrow_mut();
        bind(&mut p.predict_resp, &bac, BacT::predict_resp_in_ref());
        bind(&mut p.squash_resp, &bac, BacT::squash_resp_in_ref());
        bind(&mut p.btb_window_req, &btb_l1, BtbL1T::fixed_window_req_ref());
        bind(&mut p.btb_update, &btb_l1, BtbL1T::update_req_ref());
        bind(&mut p.btb_flush, &btb_l1, BtbL1T::flush_req_ref());
        bind(&mut p.cpred_batch_lookup, &gsh_l1, GshL1T::batch_lookup_req_ref());
        bind(&mut p.cpred_update_hist, &gsh_l1, GshL1T::update_hist_req_ref());
        bind(&mut p.cpred_train, &gsh_l1, GshL1T::train_req_ref());
        bind(&mut p.cpred_set_ghr, &gsh_l1, GshL1T::set_ghr_req_ref());
        bind(&mut p.cpred_squash_to, &gsh_l1, GshL1T::squash_to_req_ref());
        bind(&mut p.cpred_chkpt_alloc, &gsh_l1, GshL1T::chkpt_alloc_ref());
        bind(&mut p.cpred_release_head, &gsh_l1, GshL1T::release_head_req_ref());
        bind(&mut p.cpred_curr_ghr, &gsh_l1, GshL1T::curr_ghr_ref());
        bind(&mut p.cpred_chkpt_ghr, &gsh_l1, GshL1T::chkpt_ghr_at_ref());
        bind(&mut p.ras_push, &ras, RasT::push_req_ref());
        bind(&mut p.ras_pop, &ras, RasT::pop_req_ref());
        bind(&mut p.ras_squash_to, &ras, RasT::squash_to_req_ref());
        bind(&mut p.ras_commit, &ras, RasT::commit_req_ref());
        bind(&mut p.ipred_lookup, &ipred, IpredT::lookup_req_ref());
        bind(&mut p.ipred_spec_update, &ipred, IpredT::spec_update_req_ref());
        bind(&mut p.ipred_correct, &ipred, IpredT::correct_req_ref());
        bind(&mut p.ipred_squash_to, &ipred, IpredT::squash_to_req_ref());
        bind(&mut p.ipred_commit, &ipred, IpredT::commit_req_ref());

        // Multi-cycle L2 TAGE ports
        bind(&mut p.predict_provisional[0], &bac, BacT::predict_provisional_in_ref());
        bind(&mut p.l2_transport_accept[0], &transport, Transport4::accept_ref());
        bind(&mut p.l2_transport_due[0], &transport, Transport4::due_head_ref());
        bind(&mut p.l2_transport_can_finalize[0], &transport, Transport4::can_finalize_ref());
        bind(&mut p.l2_transport_finalize[0], &transport, Transport4::finalize_ref());
        bind(&mut p.l2_transport_retry[0], &transport, Transport4::retry_after_repair_ref());
        bind(&mut p.l2_transport_void[0], &transport, Transport4::void_inflight_ref());
        bind(&mut p.btb_fill[0], &btb_l1, BtbL1T::fill_req_ref());
        bind(&mut p.btb_l2_window_req[0], &btb_l2, BtbL2T::window_req_ref());
        bind(&mut p.btb_l2_update[0], &btb_l2, BtbL2T::update_req_ref());
        bind(&mut p.btb_l2_flush[0], &btb_l2, BtbL2T::flush_req_ref());
        bind(&mut p.cpred_fill[0], &gsh_l1, GshL1T::fill_req_ref());
        bind(&mut p.cpred_advance_front[0], &gsh_l1, GshL1T::advance_front_req_ref());
        bind(&mut p.cpred_retry_restore[0], &gsh_l1, GshL1T::retry_restore_req_ref());
        bind(&mut p.cpred_chkpt_write[0], &gsh_l1, GshL1T::chkpt_write_ref());
        bind(&mut p.cpred_chkpt_payload[0], &gsh_l1, GshL1T::chkpt_payload_at_ref());
        bind(&mut p.tage_window_at[0], &tage_l2, TageT::window_at_req_ref());
        bind(&mut p.tage_window_result[0], &tage_l2, TageT::window_result_req_ref());
        bind(&mut p.tage_flush_pipeline[0], &tage_l2, TageT::flush_pipeline_req_ref());
        bind(&mut p.tage_finalize_path[0], &tage_l2, TageT::finalize_path_req_ref());
        bind(&mut p.tage_retry_path[0], &tage_l2, TageT::retry_path_req_ref());
        bind(&mut p.tage_squash_path[0], &tage_l2, TageT::squash_path_req_ref());
        bind(&mut p.tage_checkpoint_image[0], &tage_l2, TageT::checkpoint_image_req_ref());
        bind(&mut p.tage_train_resolve[0], &tage_l2, TageT::train_resolve_req_ref());
        bind(&mut p.ras_forward_return[0], &ras, RasT::forward_return_ref());
        bind(&mut p.ras_enqueue_pending[0], &ras, RasT::enqueue_pending_effect_ref());
        bind(&mut p.ras_finalize_pending[0], &ras, RasT::finalize_pending_effect_ref());
        bind(&mut p.ras_cancel_pending[0], &ras, RasT::cancel_pending_from_ref());
        bind(&mut p.ipred_peek_lookup[0], &ipred, IpredT::peek_lookup_ref());
    }

    let mut seed_pc = Caller::unbound();
    let mut l2_btb_seed = Caller::unbound();
    bind(&mut seed_pc, &bac, BacT::set_pc_ref());
    bind(&mut l2_btb_seed, &btb_l2, BtbL2T::fill_req_ref());
    sim.declare_external(&seed_pc);
    sim.declare_external(&l2_btb_seed);
    sim.elaborate().expect("elaborate TAGE L2 latency-4 multi-cycle BPU");

    // Seed L2 BTB with an unconditional branch (always taken) at 0x1004 -> 0x2000;
    // L1 BTB is empty, so Stage 1 predicts fall-through while TAGE+L2 BTB vets taken -> retry.
    let mut win = BTBWindowResp {
        window_base: 0x1000,
        records: [nova::cl::types::BTB_WINDOW_REC_EMPTY; FT_SIZE_SLOTS],
        count: 1,
    };
    win.records[0] = nova::cl::types::BTBWindowRecord {
        valid: true,
        offset: 2, // 0x1004
        br_type: BranchType::DirectUncond,
        target: 0x2000,
        is_call: false,
        is_return: false,
        is_indirect: false,
        is_uncond: true,
    };
    sim.tick_with(|| l2_btb_seed.call(win));
    sim.tick_with(|| seed_pc.call((0, 0x1000)));
    for _ in 0..20 {
        sim.tick();
    }

    let t = transport.borrow();
    assert_eq!(t.retry_total.get(), 1, "expected 1 TAGE+L2 mismatch retry");
    assert!(t.finalize_count.get() >= 1, "expected finalized windows after retry");
    assert_eq!(t.triple_compared.get() + t.l2_abstain_fallback.get(), t.finalize_count.get() + t.retry_total.get());

    let head = ftq.borrow().peek_head(0).expect("finalized TAGE head");
    assert_eq!(head.start_pc, 0x1000);
    assert_eq!(head.end_pc, 0x1006);
    assert_eq!(head.term_kind, TermKind::Taken);
    assert_eq!(head.pred_target, 0x2000);
    assert_eq!(head.term_slot, Some(2));
    // TAGE checkpoint payload stored in L1 checkpoint SRAM.
    let ckpt_idx = bpu.borrow().state_rows[head.ft_bb_idx.unwrap()].ckpt_idx.unwrap();
    let payload = gsh_l1.borrow().ckpt_entries[ckpt_idx].ckpt;
    assert!(payload.is_some() && payload.unwrap().valid);
}


#[test]
fn multi_cycle_ipred_defers_checkpoint_alloc_from_stage1_to_finalize() {
    use nova::cl::types::{IPredCorrectReq, IPredLookupReq};

    let mut sim = Sim::new();
    let bac = sim.add_named("bac", BacT::construct_multi_cycle());
    let bpu = sim.add_named(
        "bpu",
        BpuT::construct_with_config(BPredConfig {
            ipred_enabled: true,
            l2_enable: true,
            predict_latency: 2,
            ..BPredConfig::default()
        }),
    );
    let transport = sim.add_named("transport", TransportT::construct());
    let btb_l1 = sim.add_named("btb_l1", BtbL1T::construct(0));
    let btb_l2 = sim.add_named("btb_l2", BtbL2T::construct(0));
    let clear_pair = BTBTargetedClearPair::build(
        &mut sim,
        "btb_clear_pair",
        &[btb_l1.clone()],
        &[btb_l2.clone()],
    );
    let gsh_l1 = sim.add_named("gsh_l1", GshL1T::construct());
    let gsh_l2 = sim.add_named("gsh_l2", GshL2T::construct());
    let ras = sim.add_named("ras", RasT::construct());
    let ipred = sim.add_named("ipred", IpredT::construct_default());
    let ftq = sim.add_named("ftq", FtqT::construct());

    {
        let mut b = bac.borrow_mut();
        bind(&mut b.bpu_predict_ft, &bpu, BpuT::predict_ft_ref());
        bind(&mut b.bpu_predict_ft_accept[0], &bpu, BpuT::predict_ft_accept_ref());
        bind(&mut b.bpu_finalized_record[0], &transport, TransportT::finalized_record_ref());
        bind(&mut b.bpu_consume_finalized[0], &transport, TransportT::consume_finalized_ref());
        bind(&mut b.bpu_retry_pending[0], &transport, TransportT::retry_pending_ref());
        bind(&mut b.bpu_void_inflight[0], &bpu, BpuT::void_inflight_ref());
        bind(&mut b.bpu_notify_ftq_full[0], &bpu, BpuT::notify_ftq_full_ref());
        bind(&mut b.bpu_update, &bpu, BpuT::update_ref());
        bind(&mut b.bpu_squash, &bpu, BpuT::squash_ref());
        bind(&mut b.bpu_is_reachable, &bpu, BpuT::is_reachable_ref());
        bind(&mut b.bpu_resolve[0], &bpu, BpuT::resolve_ref(0));
        bind(&mut b.bpu_train_filter, &bpu, BpuT::train_filter_ref());
        bind(&mut b.bpu_released_rows, &bpu, BpuT::released_rows_ref());
        bind(&mut b.bpu_btb_flush, &bpu, BpuT::btb_flush_req_ref());
        bind(&mut b.btb_clear_req, &clear_pair, BTBTargetedClearPair::clear_req_ref());
        bind(&mut b.ftq_insert, &ftq, FtqT::bac_to_ftq_ref());
        bind(&mut b.ftq_squash, &ftq, FtqT::squash_ref());
        bind(&mut b.ftq_reset_state, &ftq, FtqT::reset_state_ref());
        bind(&mut b.ftq_is_full, &ftq, FtqT::is_full_ref());
        bind(&mut b.ftq_window_space, &ftq, FtqT::window_space_ref());
        bind(&mut b.ftq_window_capacity[0], &ftq, FtqT::window_capacity_ref());
        bind(&mut b.ftq_early_insert_pair[0], &ftq, FtqT::early_insert_pair_ref());
        bind(&mut b.ftq_confirm_ft[0], &ftq, FtqT::confirm_ft_ref());
        bind(&mut b.ftq_override_ft[0], &ftq, FtqT::override_ft_ref());
        bind(&mut b.ftq_retry_ft[0], &ftq, FtqT::retry_ft_ref());
        bind(&mut b.ftq_is_ready, &ftq, FtqT::is_ready_ref());
        bind(&mut b.ftq_bb_idx_covering, &ftq, FtqT::bb_idx_covering_pc_ref());
    }
    {
        let mut p = bpu.borrow_mut();
        bind(&mut p.predict_resp, &bac, BacT::predict_resp_in_ref());
        bind(&mut p.squash_resp, &bac, BacT::squash_resp_in_ref());
        bind(&mut p.btb_window_req, &btb_l1, BtbL1T::fixed_window_req_ref());
        bind(&mut p.btb_update, &btb_l1, BtbL1T::update_req_ref());
        bind(&mut p.btb_flush, &btb_l1, BtbL1T::flush_req_ref());
        bind(&mut p.cpred_batch_lookup, &gsh_l1, GshL1T::batch_lookup_req_ref());
        bind(&mut p.cpred_update_hist, &gsh_l1, GshL1T::update_hist_req_ref());
        bind(&mut p.cpred_train, &gsh_l1, GshL1T::train_req_ref());
        bind(&mut p.cpred_set_ghr, &gsh_l1, GshL1T::set_ghr_req_ref());
        bind(&mut p.cpred_squash_to, &gsh_l1, GshL1T::squash_to_req_ref());
        bind(&mut p.cpred_chkpt_alloc, &gsh_l1, GshL1T::chkpt_alloc_ref());
        bind(&mut p.cpred_release_head, &gsh_l1, GshL1T::release_head_req_ref());
        bind(&mut p.cpred_curr_ghr, &gsh_l1, GshL1T::curr_ghr_ref());
        bind(&mut p.cpred_chkpt_ghr, &gsh_l1, GshL1T::chkpt_ghr_at_ref());
        bind(&mut p.ras_push, &ras, RasT::push_req_ref());
        bind(&mut p.ras_pop, &ras, RasT::pop_req_ref());
        bind(&mut p.ras_squash_to, &ras, RasT::squash_to_req_ref());
        bind(&mut p.ras_commit, &ras, RasT::commit_req_ref());
        bind(&mut p.ipred_lookup, &ipred, IpredT::lookup_req_ref());
        bind(&mut p.ipred_spec_update, &ipred, IpredT::spec_update_req_ref());
        bind(&mut p.ipred_correct, &ipred, IpredT::correct_req_ref());
        bind(&mut p.ipred_squash_to, &ipred, IpredT::squash_to_req_ref());
        bind(&mut p.ipred_commit, &ipred, IpredT::commit_req_ref());
        bind(&mut p.predict_provisional[0], &bac, BacT::predict_provisional_in_ref());
        bind(&mut p.l2_transport_accept[0], &transport, TransportT::accept_ref());
        bind(&mut p.l2_transport_due[0], &transport, TransportT::due_head_ref());
        bind(&mut p.l2_transport_can_finalize[0], &transport, TransportT::can_finalize_ref());
        bind(&mut p.l2_transport_finalize[0], &transport, TransportT::finalize_ref());
        bind(&mut p.l2_transport_retry[0], &transport, TransportT::retry_after_repair_ref());
        bind(&mut p.l2_transport_void[0], &transport, TransportT::void_inflight_ref());
        bind(&mut p.btb_fill[0], &btb_l1, BtbL1T::fill_req_ref());
        bind(&mut p.btb_l2_window_req[0], &btb_l2, BtbL2T::window_req_ref());
        bind(&mut p.btb_l2_update[0], &btb_l2, BtbL2T::update_req_ref());
        bind(&mut p.btb_l2_flush[0], &btb_l2, BtbL2T::flush_req_ref());
        bind(&mut p.cpred_fill[0], &gsh_l1, GshL1T::fill_req_ref());
        bind(&mut p.cpred_advance_front[0], &gsh_l1, GshL1T::advance_front_req_ref());
        bind(&mut p.cpred_retry_restore[0], &gsh_l1, GshL1T::retry_restore_req_ref());
        bind(&mut p.cpred_l2_window_at[0], &gsh_l2, GshL2T::window_at_ref());
        bind(&mut p.cpred_l2_train[0], &gsh_l2, GshL2T::train_req_ref());
        bind(&mut p.cpred_l2_chkpt_alloc[0], &gsh_l2, GshL2T::chkpt_alloc_ref());
        bind(&mut p.cpred_l2_squash_to[0], &gsh_l2, GshL2T::squash_to_req_ref());
        bind(&mut p.cpred_l2_release_head[0], &gsh_l2, GshL2T::release_head_req_ref());
        bind(&mut p.ras_forward_return[0], &ras, RasT::forward_return_ref());
        bind(&mut p.ras_enqueue_pending[0], &ras, RasT::enqueue_pending_effect_ref());
        bind(&mut p.ras_finalize_pending[0], &ras, RasT::finalize_pending_effect_ref());
        bind(&mut p.ras_cancel_pending[0], &ras, RasT::cancel_pending_from_ref());
        bind(&mut p.ipred_peek_lookup[0], &ipred, IpredT::peek_lookup_ref());
    }

    let mut seed_pc = Caller::unbound();
    let mut l2_btb_seed = Caller::unbound();
    bind(&mut seed_pc, &bac, BacT::set_pc_ref());
    bind(&mut l2_btb_seed, &btb_l2, BtbL2T::fill_req_ref());
    sim.declare_external(&seed_pc);
    sim.declare_external(&l2_btb_seed);
    sim.elaborate().expect("elaborate multi-cycle ipred rig");

    // Seed IndirectPred target cache directly for pc=0x1004 -> target 0x4000.
    {
        let mut ip = ipred.borrow_mut();
        let set_idx = ((0x1004u64 >> 2) & 0xF) as usize;
        let tag = (0x1004u64 >> 2) & 0xFFF;
        ip.target_cache[set_idx][0] = nova::cl::types::IPredTargetEntry {
            valid: true,
            tag,
            target: 0x4000,
        };
    }
    let mut win = BTBWindowResp {
        window_base: 0x1000,
        records: [nova::cl::types::BTB_WINDOW_REC_EMPTY; FT_SIZE_SLOTS],
        count: 1,
    };
    win.records[0] = nova::cl::types::BTBWindowRecord {
        valid: true,
        offset: 2, // 0x1004
        br_type: BranchType::IndirectUncond,
        target: 0,
        is_call: false,
        is_return: false,
        is_indirect: true,
        is_uncond: true,
    };
    sim.tick_with(|| l2_btb_seed.call(win));

    // Seed PC=0x1000; first visit misses L1 BTB, L2 vets indirect -> retry refills L1 BTB.
    // During Stage 1 on both first visit and retry, IPred allocates 0 checkpoints (peek_lookup only).
    sim.tick_with(|| seed_pc.call((0, 0x1000)));
    for _ in 0..5 {
        sim.tick();
        if transport.borrow().finalize_count.get() == 0 {
            assert_eq!(
                ipred.borrow().checkpoint_count(0),
                0,
                "Stage 1 must not allocate IPred checkpoint before finalize"
            );
        }
    }
    for _ in 0..8 {
        sim.tick();
    }
    let head = ftq.borrow().peek_head(0).expect("finalized indirect FTQ head");
    assert_eq!(head.start_pc, 0x1000);
    assert_eq!(head.term_kind, TermKind::Taken);
    assert_eq!(head.pred_target, 0x4000);
    assert_eq!(ipred.borrow().checkpoint_count(0), 1, "finalize must allocate IPred checkpoint");
    let row = bpu.borrow().state_rows[head.ft_bb_idx.unwrap()];
    assert!(row.ind_ck.is_some());
    assert_eq!(bpu.borrow().state_i1_violation.get(), 0);
    assert_eq!(bpu.borrow().state_release_accounting_mismatch.get(), 0);
    let _ = (IPredLookupReq::default(), IPredCorrectReq::default());
}
