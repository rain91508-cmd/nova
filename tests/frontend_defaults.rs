//! Finding 3/4 regression: composed defaults are driven by the
//! `params` constants, so flipping `MAX_FETCH_REQ_PER_CYCLE`
//! composes a coherent scalar (1) or dual (2) frontend, and the
//! bare-metal trace stub cannot silently validate trace.
//!
//! The type-identity assertions below fail to compile when a
//! top-level default is a literal that disagrees with the
//! constants (the pre-fix state under a dual flip: two lanes with
//! scalar TWB, response ring, and one bank).

use nova::cl::bpred_unit_v2::{BpuMode, CPRED_GSHARE};
use nova::cl::icache_v2::ICacheV2CL;
use nova::cl::mmu::MMUCL;
use nova::cl::o3_core::O3Core;
use nova::cl::o3_cpu::O3Cpu;
use nova::cl::params::{
    CACHE_BLK_SIZE, DUAL_FETCH_DEFAULT, FTQ_ENTRIES, ICACHE_NUM_BANKS, ICACHE_RESP_DEPTH,
    ICACHE_TWB_SIZE, ITLB_LANES, MAX_FETCH_REQ_PER_CYCLE, MAX_FT_PER_CYCLE,
    MAX_TAKEN_PRED_PER_CYCLE, MAX_WIDTH, PAIR_ENABLE_DEFAULT, TRACE_ENABLE_DEFAULT,
};
use nova::tb::bare_metal_tb::{BareMetalConfig, O3CoreBareMetalTb, TRACE_STUB_WARNING};
use nova::tb::cachehier_tb::{CacheHierConfig, O3CoreCachehierTb};

fn same_type<T>(_: Option<T>, _: Option<T>) {}

#[test]
fn params_consts_are_coherent() {
    // Shipped composed default: paired dual fetch, trace off.
    assert_eq!(MAX_FETCH_REQ_PER_CYCLE, 2);
    assert!(PAIR_ENABLE_DEFAULT);
    assert!(!TRACE_ENABLE_DEFAULT);
    assert_eq!(DUAL_FETCH_DEFAULT, MAX_FETCH_REQ_PER_CYCLE == 2);
    assert_eq!(ITLB_LANES, MAX_FETCH_REQ_PER_CYCLE);
    // Frontend spec section 2: maxFTPerCycle is 2 if pairEnable,
    // else 1; maxTakenPredPerCycle equals maxFTPerCycle. Pair and
    // dual fetch are independent enables.
    assert_eq!(MAX_FT_PER_CYCLE, if PAIR_ENABLE_DEFAULT { 2 } else { 1 });
    assert_eq!(MAX_TAKEN_PRED_PER_CYCLE, MAX_FT_PER_CYCLE);
    // ICache spec section 2 conditional defaults.
    if MAX_FETCH_REQ_PER_CYCLE == 2 {
        assert_eq!((ICACHE_NUM_BANKS, ICACHE_TWB_SIZE, ICACHE_RESP_DEPTH), (4, 8, 40));
    } else {
        assert_eq!((ICACHE_NUM_BANKS, ICACHE_TWB_SIZE, ICACHE_RESP_DEPTH), (1, 4, 36));
    }
}

#[test]
fn composed_defaults_follow_params_consts() {
    // ICache standalone default: lanes, banks, TWB, ring, and the
    // bank-set split that keeps total geometry invariant
    // (4 sets x 2 halves = 8 half-sets across all banks).
    same_type(
        None::<ICacheV2CL>,
        None::<
            ICacheV2CL<
                4,
                2,
                CACHE_BLK_SIZE,
                4,
                8,
                ICACHE_TWB_SIZE,
                ICACHE_RESP_DEPTH,
                MAX_FETCH_REQ_PER_CYCLE,
                ICACHE_NUM_BANKS,
                { 8 / ICACHE_NUM_BANKS },
            >,
        >,
    );
    // MMU standalone default: ITLB lanes.
    same_type(
        None::<MMUCL>,
        None::<MMUCL<64, 16, 32, 256, 8, 4, 8, 16, 4, 8, 4, 2, 2, 7, 1, 1, ITLB_LANES>>,
    );
    // Composed core default.
    same_type(
        None::<O3Core>,
        None::<
            O3Core<
                1,
                32,
                16,
                16,
                false,
                2,
                CPRED_GSHARE,
                CPRED_GSHARE,
                MAX_FETCH_REQ_PER_CYCLE,
                PAIR_ENABLE_DEFAULT,
                FTQ_ENTRIES,
                TRACE_ENABLE_DEFAULT,
                MAX_WIDTH,
            >,
        >,
    );
    // Composed CPU default: coherent ICache geometry with lanes.
    same_type(
        None::<O3Cpu>,
        None::<
            O3Cpu<
                1,
                32,
                16,
                16,
                false,
                2,
                CPRED_GSHARE,
                CPRED_GSHARE,
                true,
                MAX_FETCH_REQ_PER_CYCLE,
                ICACHE_TWB_SIZE,
                ICACHE_RESP_DEPTH,
                ICACHE_NUM_BANKS,
                { 8 / ICACHE_NUM_BANKS },
                PAIR_ENABLE_DEFAULT,
                FTQ_ENTRIES,
                TRACE_ENABLE_DEFAULT,
                MAX_WIDTH,
            >,
        >,
    );
    // Testbench top defaults.
    same_type(
        None::<O3CoreBareMetalTb>,
        None::<
            O3CoreBareMetalTb<
                false,
                2,
                CPRED_GSHARE,
                CPRED_GSHARE,
                MAX_FETCH_REQ_PER_CYCLE,
                PAIR_ENABLE_DEFAULT,
                FTQ_ENTRIES,
                TRACE_ENABLE_DEFAULT,
                MAX_WIDTH,
            >,
        >,
    );
    same_type(
        None::<O3CoreCachehierTb>,
        None::<
            O3CoreCachehierTb<
                false,
                2,
                CPRED_GSHARE,
                CPRED_GSHARE,
                MAX_FETCH_REQ_PER_CYCLE,
                ICACHE_TWB_SIZE,
                ICACHE_RESP_DEPTH,
                ICACHE_NUM_BANKS,
                { 8 / ICACHE_NUM_BANKS },
                PAIR_ENABLE_DEFAULT,
                FTQ_ENTRIES,
                TRACE_ENABLE_DEFAULT,
                MAX_WIDTH,
            >,
        >,
    );
}

#[test]
fn default_tops_elaborate() {
    // Whichever way the knob stands, the default tops elaborate.
    let handle = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            let tb = O3CoreCachehierTb::new(CacheHierConfig::default());
            assert_eq!(tb.cpu.icache.borrow().state_twb.len(), ICACHE_TWB_SIZE);
            assert_eq!(
                tb.cpu.icache.borrow().state_tag_ptag.len(),
                ICACHE_NUM_BANKS
            );
            assert_eq!(
                tb.cpu.icache.borrow().state_tag_ptag[0].len(),
                8 / ICACHE_NUM_BANKS
            );
            drop(tb);
            let _bm = O3CoreBareMetalTb::new(BareMetalConfig::default());
        })
        .expect("spawn default tops thread");
    handle.join().expect("default tops elaboration panicked");
}

#[test]
fn trace_modes_are_identified_and_stub_warns() {
    assert!(BpuMode::L2TageScTrace.trace_enable());
    assert!(BpuMode::L2TageScTrace4.trace_enable());
    assert!(!BpuMode::L2TageScPaired.trace_enable());
    assert!(!BpuMode::L2TageSc.trace_enable());
    // The default BpuMode is a trace mode; nova_run must not pair
    // it silently with the bare-metal stub.
    assert!(BpuMode::default().trace_enable());
    for needle in ["WARNING", "bare-metal", "check-only", "mask-set", "cachehier"] {
        assert!(
            TRACE_STUB_WARNING.contains(needle),
            "stub warning must name {needle}: {TRACE_STUB_WARNING}"
        );
    }
}
