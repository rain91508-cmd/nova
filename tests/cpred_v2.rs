//! Block-level tests for BimodalV2CL, GshareV2CL, and TageV2CL.
//! Covers `test_bimodal_v2_cl.py`, `test_gshare_v2_cl.py`,
//! `test_cpred_v2_bank_ports.py`, `test_tage_v2_train.py`, and
//! `test_tage_v2_path_component.py`.

use nova::cl::bimodal_v2::{pure as bimodal_pure, BimodalV2CL};
use nova::cl::gshare_v2::{pure as gshare_pure, GshareV2CL};
use nova::cl::params::FT_SIZE_SLOTS;
use nova::cl::tage_v2::{
    pure as tage_pure, TageEntry, TageFinalizePathReq, TageSquashPathReq, TageTrainReq,
    TageTrainResult, TageV2CL, TageWindowReq, TAGE_BANKS, TAGE_BASE_ARRAY,
    TAGE_NUM_TABLES,
};
use nova::cl::types::{
    CPredBatchLookupReq, CPredBatchLookupResp, CPredChkptAllocReq, CPredFillReqV2,
    CPredSetGhrReq, CPredSquashToReqV2, CPredTrainReqV2, CPredUpdateHistReqV2, CPredWindowReq,
    PredSide, TageWindowResult, PRED_SIDE_BASE,
};
use ratchet::{bind, Bits, Caller, Sim};

fn mk_lookup(keys: &[u64]) -> CPredBatchLookupReq {
    let mut k = [0u64; FT_SIZE_SLOTS];
    for (i, &v) in keys.iter().enumerate().take(FT_SIZE_SLOTS) {
        k[i] = v;
    }
    CPredBatchLookupReq {
        keys: k,
        count: keys.len().min(FT_SIZE_SLOTS),
        window_keys: [0u64; FT_SIZE_SLOTS],
        window_count: 0,
    }
}

fn mk_window_lookup(members: &[u64], window: &[u64]) -> CPredBatchLookupReq {
    let mut k = [0u64; FT_SIZE_SLOTS];
    for (i, &v) in members.iter().enumerate().take(FT_SIZE_SLOTS) {
        k[i] = v;
    }
    let mut wk = [0u64; FT_SIZE_SLOTS];
    for (i, &v) in window.iter().enumerate().take(FT_SIZE_SLOTS) {
        wk[i] = v;
    }
    CPredBatchLookupReq {
        keys: k,
        count: members.len().min(FT_SIZE_SLOTS),
        window_keys: wk,
        window_count: window.len().min(FT_SIZE_SLOTS),
    }
}

#[test]
fn gshare_window_reads_final_counters_at_carried_history() {
    type L2 = GshareV2CL<256, 10, 2, 1, 8, 32, true, 4>;
    let mut sim = Sim::new();
    let gshare = sim.add_named("l2", L2::construct());
    let mut fill = Caller::unbound();
    let mut read = Caller::unbound();
    bind(&mut fill, &gshare, L2::fill_req_ref());
    bind(&mut read, &gshare, L2::window_at_ref());
    sim.declare_external(&fill);
    sim.declare_external(&read);
    sim.elaborate().expect("elaborate L2 gshare");

    sim.tick_with(|| {
        fill.call(CPredFillReqV2 { key: 0x1000, value: 3, ghr: 5 });
        fill.call(CPredFillReqV2 { key: 0x1002, value: 2, ghr: 5 });
    });
    let mut window = CPredWindowReq { count: 2, ghr: 5, ..CPredWindowReq::default() };
    window.keys[..2].copy_from_slice(&[0x1002, 0x1000]);
    let mut carried = None;
    sim.tick_with(|| carried = Some(read.call(window)));
    assert_eq!(carried.unwrap().counters[..3], [2, 3, 0]);
    sim.tick();
    {
        let l2 = gshare.borrow();
        assert_eq!(l2.state_ghr[0], 0);
        assert_eq!(l2.perf.get().port_reads, 2);
        assert_eq!(l2.perf.get().port_read_collisions, 0);
    }

    let mut live = None;
    window.ghr = 0;
    sim.tick_with(|| live = Some(read.call(window)));
    assert_eq!(live.unwrap().counters[..2], [0, 0]);
}

// ===========================================================================
// BimodalV2CL tests (test_bimodal_v2_cl.py)
// ===========================================================================

#[test]
fn test_bimodal_pure_lookup_and_saturation() {
    type B = BimodalV2CL<16, 2, 1, 8, 1, false, 2>;
    let mut sim = Sim::new();
    let h = sim.add_named("bimodal", B::construct());
    let mut lookup = Caller::unbound();
    let mut train = Caller::unbound();
    let mut counter_at = Caller::unbound();
    let mut alloc = Caller::unbound();
    let mut squash_to = Caller::unbound();
    let mut set_ghr = Caller::unbound();
    let mut curr_ghr = Caller::unbound();
    let mut ckpt_count = Caller::unbound();
    let mut ckpt_head = Caller::unbound();
    let mut ckpt_ghr = Caller::unbound();

    bind(&mut lookup, &h, B::batch_lookup_req_ref());
    bind(&mut train, &h, B::train_req_ref());
    bind(&mut counter_at, &h, B::counter_at_ref());
    bind(&mut alloc, &h, B::chkpt_alloc_ref());
    bind(&mut squash_to, &h, B::squash_to_req_ref());
    bind(&mut set_ghr, &h, B::set_ghr_req_ref());
    bind(&mut curr_ghr, &h, B::curr_ghr_ref());
    bind(&mut ckpt_count, &h, B::checkpoint_count_ref());
    bind(&mut ckpt_head, &h, B::checkpoint_head_req_ref());
    bind(&mut ckpt_ghr, &h, B::chkpt_ghr_at_ref());

    sim.declare_external(&lookup);
    sim.declare_external(&train);
    sim.declare_external(&counter_at);
    sim.declare_external(&alloc);
    sim.declare_external(&squash_to);
    sim.declare_external(&set_ghr);
    sim.declare_external(&curr_ghr);
    sim.declare_external(&ckpt_count);
    sim.declare_external(&ckpt_head);
    sim.declare_external(&ckpt_ghr);
    sim.elaborate().expect("elaborate bimodal");

    // Seed counters directly: 0x40->idx 0 (3, taken+sat), 0x44->idx 1 (0, NT+sat), 0x48->idx 2 (2, taken+!sat).
    {
        let mut b = h.borrow_mut();
        b.state_counters[0] = 3;
        b.state_counters[1] = 0;
        b.state_counters[2] = 2;
    }

    let mut resp = CPredBatchLookupResp::default();
    let l = lookup.clone();
    sim.tick_with(|| {
        resp = l.call(mk_lookup(&[0x40, 0x44, 0x48]));
    });
    assert_eq!(resp.taken_mask, 0b101);
    assert_eq!(resp.sat_mask, 0b011); // 0x40 (3) and 0x44 (0) strictly saturated, 0x48 (2) is NOT
    sim.tick();
    assert_eq!(h.borrow().ckpt_count[0], 0);

    // Train 0x40 down to 0 and verify saturation clamp at 0.
    for expected in [2u8, 1, 0, 0] {
        let t = train.clone();
        sim.tick_with(|| {
            t.call(CPredTrainReqV2 {
                key: 0x40,
                taken: false,
                ckpt_idx: 0,
            });
        });
        sim.tick();
        assert_eq!(h.borrow().state_counters[0], expected);
    }

    // Train 0x44 up to 3 and verify saturation clamp at 3.
    for expected in [1u8, 2, 3, 3] {
        let t = train.clone();
        sim.tick_with(|| {
            t.call(CPredTrainReqV2 {
                key: 0x44,
                taken: true,
                ckpt_idx: 0,
            });
        });
        sim.tick();
        assert_eq!(h.borrow().state_counters[1], expected);
    }

    // Checkpoints + F-6 truncation-only squash_to (never clobbers set_ghr!).
    let mut c0 = 0;
    let mut c1 = 0;
    let mut c2 = 0;
    let a = alloc.clone();
    sim.tick_with(|| {
        c0 = a.call(CPredChkptAllocReq { ghr: 0x111 });
        c1 = a.call(CPredChkptAllocReq { ghr: 0xAAA });
        c2 = a.call(CPredChkptAllocReq { ghr: 0xBBB });
    });
    sim.tick();
    assert_ne!(c0, c1);
    assert_ne!(c1, c2);
    assert_eq!(h.borrow().ckpt_count[0], 3);

    let sg = set_ghr.clone();
    let sq = squash_to.clone();
    sim.tick_with(|| {
        sg.call(CPredSetGhrReq { g: 0xADEAD });
        sq.call(CPredSquashToReqV2 { ckpt_idx: c1 });
    });

    let mut g = 0;
    let mut cnt = 0;
    let mut hd = None;
    let mut g1 = None;
    let mut g2 = None;
    let cg = curr_ghr.clone();
    let cc = ckpt_count.clone();
    let ch = ckpt_head.clone();
    let cgr = ckpt_ghr.clone();
    sim.tick_with(|| {
        g = cg.call(0);
        cnt = cc.call(0);
        hd = ch.call(0);
        g1 = cgr.call((0, c1));
        g2 = cgr.call((0, c2));
    });
    assert_eq!(g, 0xADEAD);
    assert_eq!(cnt, 2);
    assert_eq!(hd, Some(c0));
    assert_eq!(g1, Some(0xAAA));
    assert_eq!(g2, None);

    // Verify reset clears counters, GHR, and checkpoints.
    sim.tick_reset();
    assert_eq!(h.borrow().state_ghr[0], 0);
    assert_eq!(h.borrow().state_counters[0], 0);
    assert_eq!(h.borrow().ckpt_count[0], 0);
    let _ = counter_at;
}

// ===========================================================================
// GshareV2CL tests (test_gshare_v2_cl.py)
// ===========================================================================

#[test]
fn test_gshare_hist_order_set_ghr_squash_f6_and_train_at_ckpt_h0() {
    type G = GshareV2CL<64, 8, 2, 1, 16, 1, false, 2>;
    let mut sim = Sim::new();
    let h = sim.add_named("gshare", G::construct());
    let mut hist = Caller::unbound();
    let mut set_ghr = Caller::unbound();
    let mut squash_to = Caller::unbound();
    let mut curr_ghr = Caller::unbound();
    let mut alloc = Caller::unbound();
    let mut train = Caller::unbound();
    let mut fill = Caller::unbound();
    let mut lookup = Caller::unbound();

    bind(&mut hist, &h, G::update_hist_req_ref());
    bind(&mut set_ghr, &h, G::set_ghr_req_ref());
    bind(&mut squash_to, &h, G::squash_to_req_ref());
    bind(&mut curr_ghr, &h, G::curr_ghr_ref());
    bind(&mut alloc, &h, G::chkpt_alloc_ref());
    bind(&mut train, &h, G::train_req_ref());
    bind(&mut fill, &h, G::fill_req_ref());
    bind(&mut lookup, &h, G::batch_lookup_req_ref());

    sim.declare_external(&hist);
    sim.declare_external(&set_ghr);
    sim.declare_external(&squash_to);
    sim.declare_external(&curr_ghr);
    sim.declare_external(&alloc);
    sim.declare_external(&train);
    sim.declare_external(&fill);
    sim.declare_external(&lookup);
    sim.elaborate().expect("elaborate gshare");

    // Issue order: (false, true) -> 0b01, not 0b10.
    let hc = hist.clone();
    sim.tick_with(|| {
        hc.call(CPredUpdateHistReqV2 { taken_bit: false });
        hc.call(CPredUpdateHistReqV2 { taken_bit: true });
    });
    sim.tick();
    assert_eq!(h.borrow().state_ghr[0], 0b01);

    // update_hist + set_ghr same pass -> set_ghr wins (masked to 8 bits).
    let hc2 = hist.clone();
    let sg = set_ghr.clone();
    sim.tick_with(|| {
        hc2.call(CPredUpdateHistReqV2 { taken_bit: true });
        sg.call(CPredSetGhrReq { g: 0x12A });
    });
    sim.tick();
    assert_eq!(h.borrow().state_ghr[0], 0x2A);

    // Allocate checkpoint with H0 = 0x11 while live GHR is set to 0x99.
    let mut ck = 0;
    let a = alloc.clone();
    let sg2 = set_ghr.clone();
    sim.tick_with(|| {
        ck = a.call(CPredChkptAllocReq { ghr: 0x11 });
        sg2.call(CPredSetGhrReq { g: 0x99 });
    });

    // F-6: squash_to anchor does not clobber live GHR = 0x99.
    let sq = squash_to.clone();
    sim.tick_with(|| {
        sq.call(CPredSquashToReqV2 { ckpt_idx: ck });
    });
    sim.tick();
    assert_eq!(h.borrow().state_ghr[0], 0x99);

    // H0 reader rule: train uses ckpt's 0x11, NOT live 0x99!
    let key = 0x100u64;
    let idx_ck = gshare_pure::counter_index(key, 0x11, 2, 64, 1);
    let idx_live = gshare_pure::counter_index(key, 0x99, 2, 64, 1);
    assert_ne!(idx_ck, idx_live);

    let tr = train.clone();
    sim.tick_with(|| {
        tr.call(CPredTrainReqV2 {
            key,
            taken: true,
            ckpt_idx: ck,
        });
    });
    sim.tick();
    assert_eq!(h.borrow().state_counters[idx_ck], 1);
    assert_eq!(h.borrow().state_counters[idx_live], 0);

    // Fill installs directly at carried `ghr` without changing GHR.
    let fl = fill.clone();
    sim.tick_with(|| {
        fl.call(CPredFillReqV2 {
            key,
            value: 3,
            ghr: 0x99,
        });
    });
    sim.tick();
    assert_eq!(h.borrow().state_counters[idx_live], 3);
    assert_eq!(h.borrow().state_ghr[0], 0x99);

    let mut resp = CPredBatchLookupResp::default();
    let l = lookup.clone();
    sim.tick_with(|| {
        resp = l.call(mk_lookup(&[key]));
    });
    assert_eq!(resp.taken_mask, 0b1);
    assert_eq!(resp.sat_mask, 0b1);
    let _ = curr_ghr;
}

// ===========================================================================
// Bank port class & census tests (test_cpred_v2_bank_ports.py)
// ===========================================================================

#[test]
fn test_cpred_bank_ports_2r1w_vs_1rw_and_window_charge() {
    // 2R1W: 1 predict + 1 train same bank -> both reads served, 0 read collisions, 1 landed.
    {
        type G2R = GshareV2CL<64, 8, 2, 1, 16, 8, false, 2>;
        let mut sim = Sim::new();
        let h = sim.add_named("g2r", G2R::construct());
        let mut l = Caller::unbound();
        let mut t = Caller::unbound();
        bind(&mut l, &h, G2R::batch_lookup_req_ref());
        bind(&mut t, &h, G2R::train_req_ref());
        sim.declare_external(&l);
        sim.declare_external(&t);
        sim.elaborate().unwrap();
        let (lc, tc) = (l.clone(), t.clone());
        sim.tick_with(|| {
            lc.call(mk_lookup(&[0x1000]));
            tc.call(CPredTrainReqV2 {
                key: 0x1000,
                taken: true,
                ckpt_idx: 0,
            });
        });
        sim.tick();
        let p = h.borrow().perf.get();
        assert_eq!(p.port_reads, 2);
        assert_eq!(p.port_rmw_reads, 1);
        assert_eq!(p.port_read_accesses, 2);
        assert_eq!(p.port_read_collisions, 0);
        assert_eq!(p.port_rw_conflicts, 1);
        assert_eq!(p.port_writes, 1);
        assert_eq!(p.port_writes_landed, 1);
    }

    // 1RW: 1 predict + 1 train same bank -> train defers into train_buf, drains next idle cycle.
    {
        type G1RW = GshareV2CL<4096, 8, 2, 1, 16, 32, true, 2>;
        let mut sim = Sim::new();
        let h = sim.add_named("g1rw", G1RW::construct());
        let mut l = Caller::unbound();
        let mut t = Caller::unbound();
        let mut ca = Caller::unbound();
        bind(&mut l, &h, G1RW::batch_lookup_req_ref());
        bind(&mut t, &h, G1RW::train_req_ref());
        bind(&mut ca, &h, G1RW::counter_at_ref());
        sim.declare_external(&l);
        sim.declare_external(&t);
        sim.declare_external(&ca);
        sim.elaborate().unwrap();
        let (lc, tc, cac) = (l.clone(), t.clone(), ca.clone());
        sim.tick_with(|| {
            lc.call(mk_lookup(&[0x1000]));
            tc.call(CPredTrainReqV2 {
                key: 0x1000,
                taken: true,
                ckpt_idx: 0,
            });
        });
        // R1 bypass: next cycle's COMMIT enqueues the deferred train; ONCE's counter_at sees 1!
        let mut bypassed = 0;
        sim.tick_with(|| {
            bypassed = cac.call((0x1000, 0));
        });
        assert_eq!(bypassed, 1);
        let p = h.borrow().perf.get();
        assert_eq!(p.port_reads, 2);
        assert_eq!(p.port_ops, 3);
        assert_eq!(p.port_read_collisions, 2);
        assert_eq!(p.port_train_defers, 2);
        assert_eq!(p.port_writes_landed, 0);

        // Two idle ticks: first commits counter_at's read (bank busy on 1RW), second drains train_buf!
        sim.tick();
        sim.tick();
        let idx = gshare_pure::counter_index(0x1000, 0, 2, 4096, 32);
        assert_eq!(h.borrow().state_counters[idx], 1);
        assert_eq!(h.borrow().perf.get().port_writes_landed, 1);
    }

    // One prediction read per bank leaves a read port for same-bank training.
    {
        type GW = GshareV2CL<4096, 8, 2, 1, 16, 16, false, 2>;
        let mut sim = Sim::new();
        let h = sim.add_named("gw", GW::construct());
        let mut l = Caller::unbound();
        let mut t = Caller::unbound();
        bind(&mut l, &h, GW::batch_lookup_req_ref());
        bind(&mut t, &h, GW::train_req_ref());
        sim.declare_external(&l);
        sim.declare_external(&t);
        sim.elaborate().unwrap();
        let win: Vec<u64> = (0..16).map(|i| 0x1000 + 2 * i).collect();
        let members = &win[4..7];
        let lc = l.clone();
        sim.tick_with(|| {
            lc.call(mk_window_lookup(members, &win));
            t.call(CPredTrainReqV2 {
                key: 0x1000,
                taken: true,
                ckpt_idx: 0,
            });
        });
        sim.tick();
        let p = h.borrow().perf.get();
        assert_eq!(p.port_reads, 17);
        assert_eq!(p.port_read_accesses, 17);
        assert_eq!(p.port_rmw_reads, 1);
        assert_eq!(p.port_read_collisions, 0);
        assert_eq!(p.port_writes_landed, 1);
        assert_eq!(p.bank_reads[0], 2);
        assert_eq!(p.bank_reads[1..16], [1; 15]);
    }

    // Ensure bimodal_pure & gshare_pure bank_field agree on 4B spread and 2B pair separation.
    for i in 0..4u64 {
        let b0 = bimodal_pure::bank_field(0x1000 + 4 * i, 8, 2);
        let b1 = bimodal_pure::bank_field(0x1000 + 4 * i + 2, 8, 2);
        assert_ne!(b0, b1);
        assert_eq!(b0, gshare_pure::bank_field(0x1000 + 4 * i, 8, 2));
    }
}

// ===========================================================================
// TageV2CL tests (test_tage_v2_train.py + test_tage_v2_path_component.py)
// ===========================================================================

#[test]
fn test_tage_v2_train_d6_uroom_and_atomic_refusal() {
    type T = TageV2CL<1024, TAGE_BANKS, 4>;
    let mut sim = Sim::new();
    let h = sim.add_named("tage", T::construct());
    let mut train = Caller::unbound();
    let mut win_at = Caller::unbound();
    bind(&mut train, &h, T::train_resolve_req_ref());
    bind(&mut win_at, &h, T::window_at_req_ref());
    sim.declare_external(&train);
    sim.declare_external(&win_at);
    sim.elaborate().expect("elaborate tage");

    let key = 0x8000_0006u64;
    let h_i: [u16; TAGE_NUM_TABLES] = [0x100, 0x111, 0x122, 0x133, 0x144, 0x155, 0x166, 0x177];
    let idx5 = tage_pure::tage_index(key, h_i[5]);
    let tag5 = tage_pure::tage_tag(key, tage_pure::rotl10(h_i[5], 5));
    let idx2 = tage_pure::tage_index(key, h_i[2]);
    let tag2 = tage_pure::tage_tag(key, tage_pure::rotl10(h_i[2], 2));
    let bidx = tage_pure::tage_base_index(key);

    // Seed provider (table 5, c=2, u=0), alternate (table 2, c=0 -> wrong on taken), base (c=2).
    {
        let mut b = h.borrow_mut();
        b.entries[5][idx5] = TageEntry {
            valid: true,
            tag: tag5,
            counter: 2,
            useful: 0,
        };
        b.entries[2][idx2] = TageEntry {
            valid: true,
            tag: tag2,
            counter: 0,
            useful: 0,
        };
        b.base[bidx] = 2;
    }

    // D6 on correct prediction: withholds ONLY provider counter; useful + base still update!
    let tc = train.clone();
    let mut res = nova::cl::tage_v2::TageTrainResult::default();
    sim.tick_with(|| {
        res = tc.call(TageTrainReq {
            valid: true,
            key,
            taken: true,
            predicted_taken: true,
            h_i,
            use_snapshot: false,
            provider: PredSide::default(),
            alternate: PredSide::default(),
            base_index: bidx,
            d6_sat: true,
            sc_ghr: 0,
            sc_participated: false,
            sc_low_margin: false,
        });
    });
    sim.tick();
    assert!(res.accepted);
    assert_eq!(res.uroom, 0);
    assert_eq!(h.borrow().entries[5][idx5].counter, 2); // withheld by D6
    assert_eq!(h.borrow().entries[5][idx5].useful, 1); // useful still incremented
    assert_eq!(h.borrow().base[bidx], 3); // base still incremented

    // Mispredict allocates the 2 longest non-provider not-useful tables (7 and 6) with weak NT (1).
    let tc2 = train.clone();
    sim.tick_with(|| {
        res = tc2.call(TageTrainReq {
            valid: true,
            key,
            taken: false,
            predicted_taken: true,
            h_i,
            use_snapshot: false,
            provider: PredSide::default(),
            alternate: PredSide::default(),
            base_index: bidx,
            d6_sat: true, // exemption does NOT withhold on mispredict!
            sc_ghr: 0,
            sc_participated: false,
            sc_low_margin: false,
        });
    });
    sim.tick();
    assert!(res.accepted);
    assert_eq!(res.uroom, 2);
    assert_eq!(h.borrow().entries[5][idx5].counter, 1);
    assert_eq!(h.borrow().entries[5][idx5].useful, 0);
    let idx7 = tage_pure::tage_index(key, h_i[7]);
    let idx6 = tage_pure::tage_index(key, h_i[6]);
    assert!(h.borrow().entries[7][idx7].valid && h.borrow().entries[7][idx7].counter == 1);
    assert!(h.borrow().entries[6][idx6].valid && h.borrow().entries[6][idx6].counter == 1);

    // Atomic refusal: issue a window_at so stage-2 occupies the 1RW bank port on the next commit,
    // keeping table 7's 4-entry bank buffer full -> mispredict train is atomically refused!
    let wac = win_at.clone();
    sim.tick_with(|| {
        wac.call(TageWindowReq {
            keys: [key; FT_SIZE_SLOTS],
            count: 1,
            h_i,
            path_mode: false,
            branch_keys: [0; FT_SIZE_SLOTS],
            branch_count: 0,
            ghr: 0,
            b_valid: false,
            b_keys: [0; FT_SIZE_SLOTS],
            b_count: 0,
            b_branch_keys: [0; FT_SIZE_SLOTS],
            b_branch_count: 0,
            b_ghr: 0,
        });
    });
    sim.tick(); // stage1_valid = true (stage-2 will read on next commit)
    let bank7 = idx7 & (TAGE_BANKS - 1);
    let within7 = idx7 >> 5;
    {
        let mut b = h.borrow_mut();
        for k in 0..4usize {
            let other = (((within7 + 1 + k) % 32) << 5) | bank7;
            b.buffers[7][bank7][k] = nova::cl::tage_v2::TageBufSlot {
                valid: true,
                index: other,
                entry: TageEntry {
                    valid: true,
                    tag: k as u16,
                    counter: 0,
                    useful: 0,
                },
                base_val: 0,
            };
        }
        b.entries[7][idx7] = TageEntry::default();
        b.entries[5][idx5].counter = 2;
    }
    let tc3 = train.clone();
    let _ = TAGE_BASE_ARRAY;
    sim.tick_with(|| {
        res = tc3.call(TageTrainReq {
            valid: true,
            key,
            taken: false,
            predicted_taken: true,
            h_i,
            use_snapshot: false,
            provider: PredSide::default(),
            alternate: PredSide::default(),
            base_index: bidx,
            d6_sat: false,
            sc_ghr: 0,
            sc_participated: false,
            sc_low_margin: false,
        });
    });
    assert!(!res.accepted);
    assert_eq!(h.borrow().entries[5][idx5].counter, 2);
}

#[test]
fn test_tage_v2_4stage_pipeline_and_path_ownership() {
    type T = TageV2CL<1024, TAGE_BANKS, 4>;
    let mut sim = Sim::new();
    let h = sim.add_named("tage_pipe", T::construct());
    let mut win_at = Caller::unbound();
    let mut win_res = Caller::unbound();
    let mut fin = Caller::unbound();
    let mut retry = Caller::unbound();
    let mut squash = Caller::unbound();
    let mut ckpt_img = Caller::unbound();

    bind(&mut win_at, &h, T::window_at_req_ref());
    bind(&mut win_res, &h, T::window_result_req_ref());
    bind(&mut fin, &h, T::finalize_path_req_ref());
    bind(&mut retry, &h, T::retry_path_req_ref());
    bind(&mut squash, &h, T::squash_path_req_ref());
    bind(&mut ckpt_img, &h, T::checkpoint_image_req_ref());

    sim.declare_external(&win_at);
    sim.declare_external(&win_res);
    sim.declare_external(&fin);
    sim.declare_external(&retry);
    sim.declare_external(&squash);
    sim.declare_external(&ckpt_img);
    sim.elaborate().expect("elaborate tage pipe");

    let p0 = Bits::<400>::from_u64(0x0123_4567_89AB_CDEF);
    let h0 = tage_pure::path_folds(p0);
    let mut keys = [0u64; FT_SIZE_SLOTS];
    for s in 0..FT_SIZE_SLOTS {
        keys[s] = 0x8000_0000 + 2 * (s as u64);
    }
    let key = keys[3];
    let idx5 = tage_pure::tage_index(key, h0[5]);
    let tag5 = tage_pure::tage_tag(key, tage_pure::rotl10(h0[5], 5));
    {
        let mut b = h.borrow_mut();
        b.state_path_front = p0;
        b.state_path_lookahead = p0;
        b.entries[5][idx5] = TageEntry {
            valid: true,
            tag: tag5,
            counter: 2,
            useful: 2,
        };
    }

    let mut bkeys = [0u64; FT_SIZE_SLOTS];
    bkeys[0] = 0x101;
    bkeys[1] = 0x202;

    let wa = win_at.clone();
    sim.tick_with(|| {
        wa.call(TageWindowReq {
            keys,
            count: FT_SIZE_SLOTS,
            h_i: [0; TAGE_NUM_TABLES],
            path_mode: true,
            branch_keys: bkeys,
            branch_count: 2,
            ghr: 0,
            b_valid: false,
            b_keys: [0; FT_SIZE_SLOTS],
            b_count: 0,
            b_branch_keys: [0; FT_SIZE_SLOTS],
            b_branch_count: 0,
            b_ghr: 0,
        });
    });
    // Cycle 1 commit: stage1 accepts + lookahead advances; front untouched!
    sim.tick();
    let expected_la = tage_pure::path_push(tage_pure::path_push(p0, 0x101), 0x202);
    assert_eq!(h.borrow().state_path_lookahead, expected_la);
    assert_eq!(h.borrow().state_path_front, p0);

    // Advance stage1 -> stage2 -> stage3.
    sim.tick();
    let mut got = None;
    let wr = win_res.clone();
    sim.tick_with(|| {
        got = wr.call(());
    });
    let res = got.expect("stage3 result ready");
    assert_eq!(res.h_i, h0);
    assert_eq!(res.slots[3].provider.table, 5);
    assert_eq!(res.slots[3].provider.useful, 2);

    // retry_path restores lookahead from front.
    let rt = retry.clone();
    sim.tick_with(|| rt.call(()));
    sim.tick();
    assert_eq!(h.borrow().state_path_lookahead, p0);

    // finalize_path advances front only.
    let fn_c = fin.clone();
    sim.tick_with(|| {
        fn_c.call(TageFinalizePathReq {
            keys: bkeys,
            count: 2,
        });
    });
    sim.tick();
    assert_eq!(h.borrow().state_path_front, expected_la);
    assert_eq!(h.borrow().state_path_lookahead, p0);

    // squash_path restores both registers to corrective_path(ckpt, [0x101], 0x202).
    let ckpt = tage_pure::checkpoint_alloc(p0, 0);
    let sq = squash.clone();
    sim.tick_with(|| {
        sq.call(TageSquashPathReq {
            ckpt,
            leading_keys: bkeys,
            leading_count: 1,
            z_key: 0x202,
        });
    });
    sim.tick();
    let expected_sq = tage_pure::corrective_path(ckpt, bkeys, 1, 0x202);
    assert_eq!(h.borrow().state_path_front, expected_sq);
    assert_eq!(h.borrow().state_path_lookahead, expected_sq);
    let mut img = (Bits::<400>::ZERO, [0u16; TAGE_NUM_TABLES]);
    let ci = ckpt_img.clone();
    sim.tick_with(|| {
        img = ci.call(());
    });
    assert_eq!(img.0, expected_sq);
    assert_eq!(img.1, tage_pure::path_folds(expected_sq));
}


#[test]
fn tage_v2_sc_5stage_flips_weak_provider_and_trains_sc_tables() {
    type TSc = TageV2CL<16, TAGE_BANKS, 4, true>;
    let mut sim = Sim::new();
    let tage = sim.add_named("tage_sc", TSc::construct());

    let mut wa: Caller<TageWindowReq, ()> = Caller::unbound();
    let mut wr: Caller<(), Option<TageWindowResult>> = Caller::unbound();
    let mut tr: Caller<TageTrainReq, TageTrainResult> = Caller::unbound();
    bind(&mut wa, &tage, TSc::window_at_req_ref());
    bind(&mut wr, &tage, TSc::window_result_req_ref());
    bind(&mut tr, &tage, TSc::train_resolve_req_ref());
    sim.declare_external(&wa);
    sim.declare_external(&wr);
    sim.declare_external(&tr);
    sim.elaborate().expect("elaborate 5-stage TageV2CL with SC_ENABLE=true");

    let key = 0x1004u64;
    let ghr = 0x5Au64;
    // Train base table toward weak-taken (2) and SC strongly toward NOT-taken (-6 across all 3 tables).
    // First push base counter from 0 -> 2 (2 taken updates with sc_participated=false).
    for _ in 0..2 {
        sim.tick_with(|| {
            let r = tr.call(TageTrainReq {
                valid: true,
                key,
                taken: true,
                predicted_taken: false,
                h_i: [0; TAGE_NUM_TABLES],
                use_snapshot: false,
                provider: PRED_SIDE_BASE,
                alternate: PRED_SIDE_BASE,
                base_index: tage_pure::tage_base_index(key) % 16,
                d6_sat: false,
                sc_ghr: ghr,
                sc_participated: false,
                sc_low_margin: false,
            });
            assert!(r.accepted);
        });
        sim.tick();
    }
    // Train SC 6 times toward NOT-taken (low_margin=true so SC trains every time).
    for _ in 0..6 {
        sim.tick_with(|| {
            let r = tr.call(TageTrainReq {
                valid: true,
                key,
                taken: false,
                predicted_taken: false,
                h_i: [0; TAGE_NUM_TABLES],
                use_snapshot: false,
                provider: PRED_SIDE_BASE,
                alternate: PRED_SIDE_BASE,
                base_index: tage_pure::tage_base_index(key) % 16,
                d6_sat: false,
                sc_ghr: ghr,
                sc_participated: true,
                sc_low_margin: true,
            });
            assert!(r.accepted);
        });
        sim.tick();
    }
    // Issue a 1-slot window request and verify 4 ticks later (S1->S2->S3->S4) SC result is ready.
    let mut keys = [0u64; FT_SIZE_SLOTS];
    keys[0] = key;
    sim.tick_with(|| {
        wa.call(TageWindowReq {
            keys,
            count: 1,
            h_i: [0; TAGE_NUM_TABLES],
            path_mode: false,
            branch_keys: [0; FT_SIZE_SLOTS],
            branch_count: 0,
            ghr,
            b_valid: false,
            b_keys: [0; FT_SIZE_SLOTS],
            b_count: 0,
            b_branch_keys: [0; FT_SIZE_SLOTS],
            b_branch_count: 0,
            b_ghr: 0,
        });
    });
    // After S1, S2, S3 (3 ticks), stage4 is not ready yet; after 4th tick (S4), result is ready!
    sim.tick();
    sim.tick();
    sim.tick();
    let mut got = None;
    sim.tick_with(|| {
        got = wr.call(());
    });
    let res = got.expect("5-stage TAGE-SC result ready at S4");
    assert_eq!(res.count, 1);
    assert!(res.slots[0].sc_participated, "SC must participate in 5-stage mode");
    assert!(res.slots[0].value < 2, "SC should keep/flip weak provider to NOT-taken");
}
