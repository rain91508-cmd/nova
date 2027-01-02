//! Slice 1 unit tests for LSQv2 foundations:
//! - `config.rs`: Minimal/Parity/NT=2 tiers, derived widths, Block §2.6 validation constraints.
//! - `types.rs`: `memoryType` + PMA/PBMT truth table (hand-written oracle), ring age keys,
//!   `ReqTag` encode/decode, `bank_map` expansion.
//! - `lq_support.rs`: `LqFreeListCL` (non-prealloc + prealloc, FL-1, FL-2 burst drain, reset,
//!   schedule-seed invariance), `LqPAddrModuleCL` (RAR/RAW hashes, 3 match kinds, delay 1/2,
//!   double-write fault), `LqMaskModuleCL` (64-bit overlap match, delay 2).

use nova::cl::lsq_v2::config::{
    LsqV2Config, FREE_WIDTH, MAX_FLOW_NUM, MINIMAL_LRQ_SIZE, MINIMAL_PSQ_SIZE, MINIMAL_RAR_SIZE,
    MINIMAL_RAW_SIZE, PARITY_LRQ_SIZE, PARITY_PSQ_SIZE, PARITY_RAR_SIZE, PARITY_RAW_SIZE, VLEN,
    VLENB,
};
use nova::cl::lsq_v2::lq_support::{
    pure as sup_pure, CamWriteReq, EntryMask, LqFreeListCL, LqMaskModuleCL, LqPAddrModuleCL,
    ENTRY_MASK_EMPTY,
};
use nova::cl::lsq_v2::types::{
    pure as ty_pure, BankByteEntry, PmaRegion, PmaTable, BANK_BYTE_EMPTY, MEM_TYPE_DEVICE_IO,
    MEM_TYPE_DEVICE_PBMT_NC, MEM_TYPE_MEMORY_PBMT_IO, MEM_TYPE_MEMORY_PBMT_NC, PBMT_IO, PBMT_NC,
    PBMT_PMA,
};
use nova::cl::types::MEM_TYPE_CACHEABLE;
use ratchet::{bind, Caller, Sim};

// ============================================================================
// 1. Config & Block §2.6 validation sweep
// ============================================================================

#[test]
fn config_tiers_and_derived_widths() {
    assert_eq!(VLEN, 128);
    assert_eq!(VLENB, 16);
    assert_eq!(MAX_FLOW_NUM, 16);

    let min = LsqV2Config::minimal();
    assert!(min.validate().is_ok());
    assert_eq!(min.psq_credits(), 24);
    assert_eq!(min.vlq_per_thread(), 24);
    assert_eq!(min.vsq_per_thread(), 32);
    assert_eq!(min.sq_idx_w(), 5);
    assert_eq!(min.vsq_id_w(), 7);
    assert_eq!(min.lq_idx_w(), 5);
    assert_eq!(min.lq_id_w(), 7);
    assert_eq!(min.req_tag_w(), 7);
    assert_eq!(min.tlb_hint_w(), 5);

    let p1 = LsqV2Config::parity(1);
    assert!(p1.validate().is_ok());
    assert_eq!(p1.psq_credits(), 80);
    assert_eq!(p1.sq_idx_w(), 7);
    assert_eq!(p1.vsq_id_w(), 9);
    assert_eq!(p1.lq_idx_w(), 7);
    assert_eq!(p1.lq_id_w(), 9);
    assert_eq!(p1.req_tag_w(), 9);
    assert_eq!(p1.tlb_hint_w(), 6);

    // Block §2.4a legal multi-thread parity tiers: N in {1, 2, 4} (N=8 needs PSQCredits >= 128).
    let p2 = LsqV2Config::parity(2);
    assert!(p2.validate().is_ok());
    assert_eq!(p2.vlq_per_thread(), 60);
    assert_eq!(p2.vsq_per_thread(), 64);
    assert_eq!(p2.vsq_id_w(), 8);
    assert_eq!(p2.lq_id_w(), 8);

    // Default parity(4) violates LRQ(60<64), MB(16<32), CQ(32<36); scaled parity(4) passes.
    assert!(LsqV2Config::parity(4).validate().is_err());
    let mut p4 = LsqV2Config::parity(4);
    p4.lrq_size = 64;
    p4.merge_buffer_size = 32;
    p4.completion_queue_entries = 64;
    assert!(p4.validate().is_ok());
}

#[test]
fn config_sweep_rejects_invalid_configurations() {
    // Minimal with N=2 violates PSQCredits (24) >= 2 * MaxFlowNum (32).
    let mut bad_nt = LsqV2Config::minimal();
    bad_nt.max_threads = 2;
    bad_nt.num_enabled_threads = 2;
    assert!(bad_nt.validate().is_err());

    // Parity with N=3 violates power-of-two NumEnabledThreads.
    let mut bad_pow2 = LsqV2Config::parity(1);
    bad_pow2.max_threads = 4;
    bad_pow2.num_enabled_threads = 3;
    assert!(bad_pow2.validate().is_err());

    // Minimal with ORBSize = PSQSize/4 (4) violates bundle bound 20 < 22 and minimal /2 rule.
    let mut bad_orb = LsqV2Config::minimal();
    bad_orb.orb_size = 4;
    assert!(bad_orb.validate().is_err());

    // Zero free_width rejected (LSQ-56 removed divisibility rule for banked RAW/RAR).
    let mut bad_fw = LsqV2Config::parity(1);
    bad_fw.free_width = 0;
    assert!(bad_fw.validate().is_err());

    // MergeBufferSize < uopNum_max (8).
    let mut bad_mb = LsqV2Config::minimal();
    bad_mb.merge_buffer_size = 7;
    assert!(bad_mb.validate().is_err());

    // NSQSize != VSQSize.
    let mut bad_nsq = LsqV2Config::minimal();
    bad_nsq.nsq_size = 16;
    assert!(bad_nsq.validate().is_err());

    // LFSTEntries != 2^SSIDW.
    let mut bad_lfst = LsqV2Config::minimal();
    bad_lfst.lfst_entries = 32;
    assert!(bad_lfst.validate().is_err());

    // LRSC reservation set exp out of 3..=6.
    let mut bad_rsv = LsqV2Config::minimal();
    bad_rsv.lrsc_rsv_set_exp = 7;
    assert!(bad_rsv.validate().is_err());

    // Silence unused constants check in test build.
    assert_eq!(
        (
            MINIMAL_RAR_SIZE,
            MINIMAL_RAW_SIZE,
            MINIMAL_LRQ_SIZE,
            MINIMAL_PSQ_SIZE,
            PARITY_RAR_SIZE,
            PARITY_RAW_SIZE,
            PARITY_LRQ_SIZE,
            PARITY_PSQ_SIZE
        ),
        (24, 12, 24, 16, 96, 56, 60, 64)
    );
}

// ============================================================================
// 2. memoryType, PMA+PBMT truth table (hand-written oracle), ring age, ReqTag
// ============================================================================

#[test]
fn memory_type_predicates_and_pma_pbmt_truth_table() {
    // Hand-written truth table oracle per Block §5.1 and §5.2:
    // (is_device_region, cacheable, pbmt) -> expected 3-bit code
    let oracle: [(bool, bool, u8, u8); 12] = [
        // Memory, Cacheable
        (false, true, PBMT_PMA, MEM_TYPE_CACHEABLE),
        (false, true, PBMT_NC, MEM_TYPE_MEMORY_PBMT_NC),
        (false, true, PBMT_IO, MEM_TYPE_MEMORY_PBMT_IO),
        // Memory, Non-Cacheable (PMA-NC memory maps to memoryPbmtIo under PBMT=PMA)
        (false, false, PBMT_PMA, MEM_TYPE_MEMORY_PBMT_IO),
        (false, false, PBMT_NC, MEM_TYPE_MEMORY_PBMT_NC),
        (false, false, PBMT_IO, MEM_TYPE_MEMORY_PBMT_IO),
        // Device, Non-Cacheable (PBMT=NC overrides PMA -> devicePbmtNc)
        (true, false, PBMT_PMA, MEM_TYPE_DEVICE_IO),
        (true, false, PBMT_NC, MEM_TYPE_DEVICE_PBMT_NC),
        (true, false, PBMT_IO, MEM_TYPE_DEVICE_IO),
        // Device, Cacheable flag ignored for device
        (true, true, PBMT_PMA, MEM_TYPE_DEVICE_IO),
        (true, true, PBMT_NC, MEM_TYPE_DEVICE_PBMT_NC),
        (true, true, PBMT_IO, MEM_TYPE_DEVICE_IO),
    ];

    for (dev, cacheable, pbmt, expected) in oracle {
        let table = PmaTable::from_slice(&[PmaRegion {
            valid: true,
            base: 0x1000,
            size: 0x1000,
            is_device_region: dev,
            cacheable,
        }]);
        let got = ty_pure::classify_mem_type(&table, 0x1234, pbmt);
        assert_eq!(got, expected, "dev={dev} cacheable={cacheable} pbmt={pbmt}");
    }

    // Overlapping PMA regions: last match wins (Block §2.5).
    let overlap_table = PmaTable::from_slice(&[
        PmaRegion {
            valid: true,
            base: 0,
            size: 0, // full space cacheable
            is_device_region: false,
            cacheable: true,
        },
        PmaRegion {
            valid: true,
            base: 0x4000_0000,
            size: 0x1000,
            is_device_region: true,
            cacheable: false,
        },
    ]);
    assert_eq!(
        ty_pure::classify_mem_type(&overlap_table, 0x8000_0000, PBMT_PMA),
        MEM_TYPE_CACHEABLE
    );
    assert_eq!(
        ty_pure::classify_mem_type(&overlap_table, 0x4000_0040, PBMT_PMA),
        MEM_TYPE_DEVICE_IO
    );
    assert_eq!(
        ty_pure::classify_mem_type(&overlap_table, 0x4000_0040, PBMT_NC),
        MEM_TYPE_DEVICE_PBMT_NC
    );

    // Derived bit predicates.
    assert!(ty_pure::is_cacheable(MEM_TYPE_CACHEABLE));
    assert!(!ty_pure::is_device_region(MEM_TYPE_CACHEABLE));
    assert!(!ty_pure::is_mmio(MEM_TYPE_CACHEABLE));
    assert!(!ty_pure::is_pbmt_nc(MEM_TYPE_CACHEABLE));

    assert!(ty_pure::is_pbmt_nc(MEM_TYPE_MEMORY_PBMT_NC));
    assert!(!ty_pure::is_mmio(MEM_TYPE_MEMORY_PBMT_NC));

    assert!(ty_pure::is_mmio(MEM_TYPE_MEMORY_PBMT_IO));
    assert!(!ty_pure::is_pbmt_nc(MEM_TYPE_MEMORY_PBMT_IO));

    assert!(ty_pure::is_device_region(MEM_TYPE_DEVICE_PBMT_NC));
    assert!(ty_pure::is_pbmt_nc(MEM_TYPE_DEVICE_PBMT_NC));
    assert!(!ty_pure::is_mmio(MEM_TYPE_DEVICE_PBMT_NC));

    assert!(ty_pure::is_device_region(MEM_TYPE_DEVICE_IO));
    assert!(ty_pure::is_mmio(MEM_TYPE_DEVICE_IO));
    assert!(!ty_pure::is_pbmt_nc(MEM_TYPE_DEVICE_IO));
}

#[test]
#[should_panic(expected = "reserved memoryType")]
fn reserved_memory_type_panics() {
    let _ = ty_pure::is_cacheable(0b011);
}

#[test]
#[should_panic(expected = "reserved PBMT=11")]
fn reserved_pbmt_11_panics() {
    let t = PmaTable::default_all_cacheable();
    let _ = ty_pure::classify_mem_type(&t, 0x1000, 0b11);
}

#[test]
#[should_panic(expected = "unmatched paddr")]
fn unmatched_pma_address_panics() {
    let t = PmaTable::from_slice(&[PmaRegion {
        valid: true,
        base: 0x2000,
        size: 0x1000,
        is_device_region: false,
        cacheable: true,
    }]);
    let _ = ty_pure::classify_mem_type(&t, 0x1000, PBMT_PMA);
}

#[test]
fn ring_age_predicates_across_wrap() {
    // 9-bit VSQIdW (safe distance 256, modulus 512).
    let w = 9u32;
    let a = ty_pure::age_key(500, w);
    let b = ty_pure::age_key(520, w); // wrapped to 8
    assert!(ty_pure::is_before(a, b, w));
    assert!(ty_pure::is_after(b, a, w));
    assert!(ty_pure::is_not_before(b, a, w));
    assert!(ty_pure::is_not_before(a, a, w));
    assert!(!ty_pure::is_before(a, a, w));
    assert!(!ty_pure::is_before(b, a, w));
}

#[test]
fn req_tag_and_bank_map_expansion() {
    let tag = ty_pure::encode_req_tag(true, false, 117, 7);
    let dec = ty_pure::decode_req_tag(tag, 7);
    assert!(dec.is_sq);
    assert!(!dec.is_frag1);
    assert_eq!(dec.idx, 117);

    let mut bm = [BANK_BYTE_EMPTY; VLENB];
    bm[0] = BankByteEntry {
        present: true,
        bankaddr: 0, // offset 0
    };
    bm[3] = BankByteEntry {
        present: true,
        bankaddr: 2, // offset 3 + 16*2 = 35
    };
    bm[15] = BankByteEntry {
        present: true,
        bankaddr: 3, // offset 15 + 16*3 = 63
    };
    let mask = ty_pure::expand_bank_map_to_line_mask(&bm);
    assert_eq!(mask, (1u64 << 0) | (1u64 << 35) | (1u64 << 63));
}

// ============================================================================
// 3. LqFreeListCL tests (non-prealloc, prealloc, FL-1, FL-2, reset, seeds)
// ============================================================================

fn run_freelist_trace(seed: Option<u64>) -> (Vec<usize>, Vec<usize>) {
    let mut sim = Sim::new();
    if let Some(s) = seed {
        sim.set_sched_seed(s);
    }
    let fl = sim.add_named("fl", LqFreeListCL::<16, 4>::construct(false));
    let mut can_alloc: Caller<usize, bool> = Caller::unbound();
    let mut alloc_slot: Caller<usize, usize> = Caller::unbound();
    let mut do_alloc: Caller<usize, ()> = Caller::unbound();
    let mut free_c: Caller<EntryMask, ()> = Caller::unbound();
    let mut valid_cnt: Caller<(), usize> = Caller::unbound();
    bind(&mut can_alloc, &fl, LqFreeListCL::<16, 4>::can_allocate_ref());
    bind(&mut alloc_slot, &fl, LqFreeListCL::<16, 4>::allocate_slot_ref());
    bind(&mut do_alloc, &fl, LqFreeListCL::<16, 4>::do_allocate_ref());
    bind(&mut free_c, &fl, LqFreeListCL::<16, 4>::free_ref());
    bind(&mut valid_cnt, &fl, LqFreeListCL::<16, 4>::valid_count_ref());
    let id_can = sim.declare_external(&can_alloc);
    let id_slot = sim.declare_external(&alloc_slot);
    let id_do = sim.declare_external(&do_alloc);
    let id_free = sim.declare_external(&free_c);
    let id_vc = sim.declare_external(&valid_cnt);
    sim.elaborate().expect("elaborate LqFreeListCL");

    let mut allocated_ids = Vec::new();
    let mut valid_counts = Vec::new();

    // Ticks 0..3: allocate all 16 slots in 4 batches of 4.
    for _ in 0..4 {
        let mut batch = Vec::new();
        let mut p_can = || {
            for off in 0..4 {
                assert!(can_alloc.call(off));
            }
        };
        let mut p_slot = || {
            for off in 0..4 {
                batch.push(alloc_slot.call(off));
            }
        };
        let mut p_do = || {
            do_alloc.call(4);
        };
        let mut p_vc = || {
            valid_counts.push(valid_cnt.call(()));
        };
        sim.tick_parts(&mut [
            (id_can, &mut p_can),
            (id_slot, &mut p_slot),
            (id_do, &mut p_do),
            (id_vc, &mut p_vc),
        ]);
        allocated_ids.extend(batch);
    }
    assert_eq!(allocated_ids, (0..16).collect::<Vec<_>>());

    // Tick 4: pool is full (`can_allocate(0) == false`). Free burst of 10 slots: {2,3,5,6,7,8,9,10,11,12}.
    let burst = [2, 3, 5, 6, 7, 8, 9, 10, 11, 12];
    let mut mask = ENTRY_MASK_EMPTY;
    for &b in &burst {
        mask = sup_pure::mask_set(mask, b);
    }
    let mut p_can4 = || {
        assert!(!can_alloc.call(0));
    };
    let mut p_free4 = || {
        free_c.call(mask);
    };
    let mut p_vc4 = || {
        valid_counts.push(valid_cnt.call(()));
    };
    sim.tick_parts(&mut [
        (id_can, &mut p_can4),
        (id_free, &mut p_free4),
        (id_vc, &mut p_vc4),
    ]);

    // Tick 5 (N+1): FL-2 says mask was accepted at tick 5 COMMIT, NOT drained yet -> still full!
    let mut p_can5 = || {
        assert!(!can_alloc.call(0), "FL-2 violated: slot became allocatable at N+1");
    };
    let mut p_vc5 = || {
        valid_counts.push(valid_cnt.call(()));
    };
    sim.tick_parts(&mut [(id_can, &mut p_can5), (id_vc, &mut p_vc5)]);

    // Tick 6 (N+2): first FREE_WIDTH=4 lowest bits drained: {2, 3, 5, 6}.
    // Tick 7 (N+3): next 4 drained: {7, 8, 9, 10}.
    // Tick 8 (N+4): last 2 drained: {11, 12}.
    let mut reallocated = Vec::new();
    let expected_avail = [4usize, 4, 2];
    for &exp_k in &expected_avail {
        let mut p_can = || {
            for off in 0..exp_k {
                assert!(can_alloc.call(off));
            }
            assert!(!can_alloc.call(exp_k));
        };
        let mut p_slot = || {
            for off in 0..exp_k {
                reallocated.push(alloc_slot.call(off));
            }
        };
        let mut p_do = || {
            do_alloc.call(exp_k);
        };
        let mut p_vc = || {
            valid_counts.push(valid_cnt.call(()));
        };
        sim.tick_parts(&mut [
            (id_can, &mut p_can),
            (id_slot, &mut p_slot),
            (id_do, &mut p_do),
            (id_vc, &mut p_vc),
        ]);
    }
    assert_eq!(reallocated, burst.to_vec());
    assert_eq!(FREE_WIDTH, 4);

    // Reset and verify clean pool recovery.
    sim.tick_reset();
    let mut p_after_rst = || {
        assert!(can_alloc.call(0));
        assert_eq!(valid_cnt.call(()), 0);
    };
    sim.tick_parts(&mut [(id_can, &mut p_after_rst)]);

    (reallocated, valid_counts)
}

#[test]
fn freelist_fl2_burst_drain_reset_and_seed_invariance() {
    let base = run_freelist_trace(None);
    assert_eq!(base, run_freelist_trace(Some(42)));
    assert_eq!(base, run_freelist_trace(Some(7)));
}

#[test]
fn freelist_prealloc_mode_headroom() {
    let mut sim = Sim::new();
    let fl = sim.add_named("fl_raw", LqFreeListCL::<12, 3>::construct(true));
    let mut can_alloc: Caller<usize, bool> = Caller::unbound();
    let mut do_alloc: Caller<usize, ()> = Caller::unbound();
    bind(&mut can_alloc, &fl, LqFreeListCL::<12, 3>::can_allocate_ref());
    bind(&mut do_alloc, &fl, LqFreeListCL::<12, 3>::do_allocate_ref());
    let id_can = sim.declare_external(&can_alloc);
    let id_do = sim.declare_external(&do_alloc);
    sim.elaborate().expect("elaborate prealloc LqFreeListCL");

    // Cycle 0: reg_count=12, alloc_width=3 -> headroom = 9, can allocate 3.
    sim.tick_parts(&mut [
        (id_can, &mut || {
            assert!(can_alloc.call(0));
            assert!(can_alloc.call(2));
        }),
        (id_do, &mut || do_alloc.call(3)),
    ]);
    // Cycle 1: reg_count still 12 (1-cycle lag), count=9 -> can allocate 3.
    sim.tick_parts(&mut [
        (id_can, &mut || assert!(can_alloc.call(2))),
        (id_do, &mut || do_alloc.call(3)),
    ]);
    // Cycle 2: reg_count=9, count=6 -> headroom = 6, can allocate 3.
    sim.tick_parts(&mut [
        (id_can, &mut || assert!(can_alloc.call(2))),
        (id_do, &mut || do_alloc.call(3)),
    ]);
    // Cycle 3: reg_count=6, count=3 -> headroom = 3 (offset 0..2 ok), don't alloc.
    sim.tick_parts(&mut [(id_can, &mut || {
        assert!(can_alloc.call(2));
        assert!(!can_alloc.call(3));
    })]);
    // Cycle 4: reg_count=3 <= alloc_width(3) -> treated as full (`can_allocate(0) == false`).
    sim.tick_parts(&mut [(id_can, &mut || {
        assert!(!can_alloc.call(0));
    })]);
}

#[test]
#[should_panic(expected = "FL-1")]
fn freelist_fl1_double_free_panics() {
    let mut sim = Sim::new();
    let fl = sim.add_named("fl", LqFreeListCL::<8, 4>::construct(false));
    let mut do_alloc: Caller<usize, ()> = Caller::unbound();
    let mut free_c: Caller<EntryMask, ()> = Caller::unbound();
    bind(&mut do_alloc, &fl, LqFreeListCL::<8, 4>::do_allocate_ref());
    bind(&mut free_c, &fl, LqFreeListCL::<8, 4>::free_ref());
    let id_do = sim.declare_external(&do_alloc);
    let id_free = sim.declare_external(&free_c);
    sim.elaborate().expect("elaborate");

    sim.tick_parts(&mut [(id_do, &mut || do_alloc.call(1))]);
    let m0 = sup_pure::mask_set(ENTRY_MASK_EMPTY, 0);
    sim.tick_parts(&mut [(id_free, &mut || free_c.call(m0))]);
    // Second free of slot 0 while pending in free_mask -> must panic FL-1!
    sim.tick_parts(&mut [(id_free, &mut || free_c.call(m0))]);
    sim.tick();
}

// ============================================================================
// 4. LqPAddrModuleCL & LqMaskModuleCL tests
// ============================================================================

#[test]
fn rar_and_raw_hashes_exact_semantics() {
    // Hand-written RAR hash oracle (LQSupport §3.1).
    let pa: u64 = 0x0002_ABCD_EF12_3456 & ((1u64 << 50) - 1);
    let mut exp_low = 0u16;
    for i in 0..5u32 {
        let b = (((pa >> (6 + i)) ^ (pa >> (49 - i))) & 1) as u16;
        exp_low |= b << i;
    }
    let mut exp_high = 0u16;
    for i in 0..11u32 {
        let b = (((pa >> (6 + i)) ^ (pa >> (17 + i)) ^ (pa >> (28 + i)) ^ (pa >> (39 + i))) & 1)
            as u16;
        exp_high |= b << i;
    }
    let exp_rar = (exp_high << 5) | exp_low;
    assert_eq!(sup_pure::gen_partial_paddr_rar(pa), exp_rar);
    // Low 6 bits (cache line offset) do not change RAR hash.
    assert_eq!(
        sup_pure::gen_partial_paddr_rar(pa & !0x3F),
        sup_pure::gen_partial_paddr_rar((pa & !0x3F) | 0x3F)
    );

    // RAW key (LQSupport §3.2): bit 28 breaks 256MB alias.
    let a0 = 0x0000_0000_0000_1000u64;
    let a1 = a0 ^ (1u64 << 28); // 256 MB apart
    assert_ne!(
        sup_pure::gen_partial_paddr_raw(a0) >> 2,
        sup_pure::gen_partial_paddr_raw(a1) >> 2
    );
    // Structural alias: differing in both bit j and bit j+22 cancels in XOR.
    let j = 10u32;
    let a2 = a0 ^ (1u64 << j) ^ (1u64 << (j + 22));
    assert_eq!(
        sup_pure::gen_partial_paddr_raw(a0) >> 2,
        sup_pure::gen_partial_paddr_raw(a2) >> 2
    );
}

#[test]
fn paddr_and_mask_cam_delayed_visibility() {
    // RAR delay = 1, RAW delay = 2.
    let mut sim = Sim::new();
    let rar_cam = sim.add_named("rar_cam", LqPAddrModuleCL::<16, 4>::construct(1));
    let raw_cam = sim.add_named("raw_cam", LqPAddrModuleCL::<16, 4>::construct(2));
    let raw_mask = sim.add_named("raw_mask", LqMaskModuleCL::<16, 4>::construct(2));

    let mut rar_w: Caller<CamWriteReq, ()> = Caller::unbound();
    let mut rar_m: Caller<u16, EntryMask> = Caller::unbound();
    let mut raw_w: Caller<CamWriteReq, ()> = Caller::unbound();
    let mut raw_r: Caller<usize, u64> = Caller::unbound();
    let mut raw_m: Caller<u32, EntryMask> = Caller::unbound();
    let mut msk_w: Caller<CamWriteReq, ()> = Caller::unbound();
    let mut msk_m: Caller<u64, EntryMask> = Caller::unbound();

    bind(&mut rar_w, &rar_cam, LqPAddrModuleCL::<16, 4>::write_ref());
    bind(
        &mut rar_m,
        &rar_cam,
        LqPAddrModuleCL::<16, 4>::release_match_ref(),
    );
    bind(&mut raw_w, &raw_cam, LqPAddrModuleCL::<16, 4>::write_ref());
    bind(&mut raw_r, &raw_cam, LqPAddrModuleCL::<16, 4>::read_ref());
    bind(
        &mut raw_m,
        &raw_cam,
        LqPAddrModuleCL::<16, 4>::violation_match_ref(),
    );
    bind(&mut msk_w, &raw_mask, LqMaskModuleCL::<16, 4>::write_ref());
    bind(
        &mut msk_m,
        &raw_mask,
        LqMaskModuleCL::<16, 4>::overlap_match_ref(),
    );

    let id_rar_w = sim.declare_external(&rar_w);
    let id_rar_m = sim.declare_external(&rar_m);
    let id_raw_w = sim.declare_external(&raw_w);
    let id_raw_r = sim.declare_external(&raw_r);
    let id_raw_m = sim.declare_external(&raw_m);
    let id_msk_w = sim.declare_external(&msk_w);
    let id_msk_m = sim.declare_external(&msk_m);
    sim.elaborate().expect("elaborate CAMs");

    let pa = 0x0000_0001_0000_2040u64;
    let rar_k = sup_pure::gen_partial_paddr_rar(pa);
    let raw_k = sup_pure::gen_partial_paddr_raw(pa);
    let raw_k_diff_lo2 = (raw_k & !0x3) | ((raw_k + 1) & 0x3);

    // Cycle 0: write entry 3 in all three CAMs.
    sim.tick_parts(&mut [
        (id_rar_w, &mut || {
            rar_w.call(CamWriteReq {
                valid: true,
                entry_id: 3,
                key: rar_k as u64,
            })
        }),
        (id_raw_w, &mut || {
            raw_w.call(CamWriteReq {
                valid: true,
                entry_id: 3,
                key: raw_k as u64,
            })
        }),
        (id_msk_w, &mut || {
            msk_w.call(CamWriteReq {
                valid: true,
                entry_id: 3,
                key: 0x00FF,
            })
        }),
    ]);

    // Cycle 1 (N+1):
    // - RAR (delay 1): CAM match IS visible.
    // - RAW (delay 2): read() IS visible (RegEnable), CAM match is NOT yet visible.
    // - Mask (delay 2): overlap_match NOT yet visible.
    sim.tick_parts(&mut [
        (id_rar_m, &mut || {
            assert!(sup_pure::mask_get(rar_m.call(rar_k), 3));
        }),
        (id_raw_r, &mut || {
            assert_eq!(raw_r.call(3), raw_k as u64);
        }),
        (id_raw_m, &mut || {
            assert!(!sup_pure::mask_get(raw_m.call(raw_k), 3));
        }),
        (id_msk_m, &mut || {
            assert!(!sup_pure::mask_get(msk_m.call(0x0008), 3));
        }),
    ]);

    // Cycle 2 (N+2):
    // - RAW (delay 2): CAM match IS visible, and ignores low 2 bits [1:0].
    // - Mask (delay 2): overlap_match IS visible (bit 3 overlaps 0x0008, does not overlap 0x0100).
    sim.tick_parts(&mut [
        (id_raw_m, &mut || {
            assert!(sup_pure::mask_get(raw_m.call(raw_k), 3));
            assert!(sup_pure::mask_get(raw_m.call(raw_k_diff_lo2), 3));
        }),
        (id_msk_m, &mut || {
            assert!(sup_pure::mask_get(msk_m.call(0x0008), 3));
            assert!(!sup_pure::mask_get(msk_m.call(0x0100), 3));
        }),
    ]);
}

#[test]
#[should_panic(expected = "same-cycle double write")]
fn paddr_cam_same_cycle_double_write_panics() {
    let mut sim = Sim::new();
    let cam = sim.add_named("cam", LqPAddrModuleCL::<8, 4>::construct(1));
    let mut w: Caller<CamWriteReq, ()> = Caller::unbound();
    bind(&mut w, &cam, LqPAddrModuleCL::<8, 4>::write_ref());
    let id_w = sim.declare_external(&w);
    sim.elaborate().expect("elaborate");

    sim.tick_parts(&mut [(id_w, &mut || {
        w.call(CamWriteReq {
            valid: true,
            entry_id: 2,
            key: 0x11,
        });
        w.call(CamWriteReq {
            valid: true,
            entry_id: 2,
            key: 0x22,
        });
    })]);
    sim.tick();
}


// ============================================================================
// 5. DEV3-S1 tests (config.rs, types.rs, lq_support.rs vs 2eafc5e)
// ============================================================================

#[test]
fn dev3_s1_config_params_and_block26_constraints() {
    use nova::cl::lsq_v2::config::{
        ALLOC_GEN_W, COMPLETION_QUEUE_ENTRIES, DTLB_TRACKER_ENTRIES, FAULT_RECORD_ENTRIES,
        FORWARD_HASH_BITS, FORWARD_SELECT_WIDTH, LFST_BANKS, LFST_BANK_PORTS, MAX_DEP_RETRIES,
        MAX_DRAIN_DENIALS, MERGE_BUFFER_WALK_CHUNK, NSQ_WALK_CHUNK, PSQ_BANKS,
        PSQ_CLEAN_NODES_PER_CYCLE, PSQ_DATA_READ_PORTS_PER_BANK, PSQ_WALK_CHUNK, RAR_BANKS,
        RAR_BANK_PORTS, RAW_BANKS, RAW_BANK_PORTS, RAW_SETTLE_GROUP_DEPTH, SLOW_WALK_CHANNELS,
        SSIT_BANKS, SSIT_BANK_PORTS, STORE_SET_WALK_CHUNK, UOP_NUM_MAX, VLQ_WALK_CHUNK,
        VSQ_WALK_CHUNK,
    };
    assert_eq!(UOP_NUM_MAX, 64);
    assert_eq!(PARITY_LRQ_SIZE, 60);
    assert_eq!((PSQ_BANKS, PSQ_DATA_READ_PORTS_PER_BANK), (2, 2));
    assert_eq!((RAW_BANKS, RAW_BANK_PORTS, RAW_SETTLE_GROUP_DEPTH), (4, 2, 8));
    assert_eq!((RAR_BANKS, RAR_BANK_PORTS), (4, 2));
    assert_eq!((SSIT_BANKS, SSIT_BANK_PORTS, LFST_BANKS, LFST_BANK_PORTS), (4, 4, 4, 4));
    assert_eq!(
        (
            PSQ_WALK_CHUNK,
            PSQ_CLEAN_NODES_PER_CYCLE,
            VSQ_WALK_CHUNK,
            VLQ_WALK_CHUNK,
            NSQ_WALK_CHUNK,
            MERGE_BUFFER_WALK_CHUNK,
            STORE_SET_WALK_CHUNK,
        ),
        (16, 4, 16, 16, 16, 16, 16)
    );
    assert_eq!((FORWARD_HASH_BITS, FORWARD_SELECT_WIDTH), (10, 8));
    assert_eq!(
        (
            FAULT_RECORD_ENTRIES,
            COMPLETION_QUEUE_ENTRIES,
            DTLB_TRACKER_ENTRIES,
            SLOW_WALK_CHANNELS,
            MAX_DRAIN_DENIALS,
            MAX_DEP_RETRIES,
            ALLOC_GEN_W,
        ),
        (32, 32, 16, 1, 4, 4, 4)
    );

    // Non-power-of-two CompletionQueueEntries rejected (LSQ-91/92).
    let mut bad_cq = LsqV2Config::parity(1);
    bad_cq.completion_queue_entries = 36;
    assert!(bad_cq.validate().is_err());

    // RawSettleGroupDepth < P0Slots + 4 rejected (LSQ-73).
    let mut bad_sg = LsqV2Config::parity(1);
    bad_sg.raw_settle_group_depth = 7;
    assert!(bad_sg.validate().is_err());

    // PsqBanks not dividing PSQSize rejected.
    let mut bad_pb = LsqV2Config::parity(1);
    bad_pb.psq_banks = 3;
    assert!(bad_pb.validate().is_err());

    // Walk chunk below floor rejected.
    let mut bad_wc = LsqV2Config::parity(1);
    bad_wc.psq_walk_chunk = 2;
    assert!(bad_wc.validate().is_err());
}

#[test]
#[should_panic(expected = "4 KB page-aligned")]
fn dev3_s1_pma_rejects_unaligned_region() {
    let _ = PmaTable::from_slice(&[PmaRegion {
        valid: true,
        base: 0x1040,
        size: 0x1000,
        is_device_region: true,
        cacheable: false,
    }]);
}

#[test]
fn dev3_s1_freelist_non_divisible_bank_and_partial_drain_mask() {
    let mut fl14 = nova::cl::lsq_v2::lq_support::FreeListState::<14>::initialized();
    assert_eq!(sup_pure::fl_free_count(&fl14), 14);
    sup_pure::fl_commit_step(&mut fl14, 3, ENTRY_MASK_EMPTY, 3);
    sup_pure::fl_commit_step(&mut fl14, 3, ENTRY_MASK_EMPTY, 3);
    let mut fm = ENTRY_MASK_EMPTY;
    for i in 0..6 {
        fm = sup_pure::mask_set(fm, i);
    }
    let drained0 = sup_pure::fl_commit_step_ex(&mut fl14, 0, fm, 3);
    assert!(sup_pure::mask_is_empty(drained0), "FL-2: no same-cycle drain");
    let drained1 = sup_pure::fl_commit_step_ex(&mut fl14, 0, ENTRY_MASK_EMPTY, 3);
    assert_eq!(sup_pure::mask_count(drained1), 4);
    let drained2 = sup_pure::fl_commit_step_ex(&mut fl14, 0, ENTRY_MASK_EMPTY, 3);
    assert_eq!(sup_pure::mask_count(drained2), 2);
    assert!(sup_pure::mask_get(drained2, 4) && sup_pure::mask_get(drained2, 5));

    let fl3 = nova::cl::lsq_v2::lq_support::FreeListState::<3>::initialized();
    assert_eq!(sup_pure::fl_free_count(&fl3), 3);
}

#[test]
#[should_panic(expected = "newborn")]
fn dev3_s1_freelist_rejects_same_cycle_newborn_free() {
    let mut fl = nova::cl::lsq_v2::lq_support::FreeListState::<8>::initialized();
    let fm = sup_pure::mask_set(ENTRY_MASK_EMPTY, 0);
    sup_pure::fl_commit_step(&mut fl, 1, fm, 3);
}
