//! Phase 0A: Configuration & shared contract fixture tests.
//!
//! Verifies all build presets (`P`, `D`, `E4`, `E5`, `S`, `W8`, `W4`, `T8`, `T4`),
//! legal width sweeps, rejection of impossible depths/incompatible modes,
//! 112-bit `TraceTemplate` packing, and Phase 0A module shell registration.

use nova::cl::params::{
    FrontendBuildPreset, FrontendTraceConfig, DECODE_WIDTH_PARITY, DECODE_WIDTH_TRACE,
    FTQ_ENTRIES_PAIRED_MIN, MAX_WIDTH, TRACE_TEMPLATE_WIDTH_BITS,
};
use nova::cl::types::{
    TraceOperand, TraceTemplate, FT_CONFIRM_BUNDLE_EMPTY, FT_OVERRIDE_BUNDLE_EMPTY,
    FT_RETRY_BUNDLE_EMPTY, FT_TOKEN_EMPTY, ICACHE_LINE_REF_EMPTY, ICACHE_MASK_SET_REQ_EMPTY,
    ICACHE_TRACE_ACCESS_EXT_EMPTY, ROB_TAG_NONE, TCT_FEEDBACK_BUNDLE_EMPTY, TCT_HINT_BUNDLE_EMPTY,
    TRACE_CAPTURE_ACCEPT_EMPTY, TRACE_CAPTURE_RETIRE_EMPTY, TRACE_OPERAND_ABSENT,
    TRACE_OPERAND_FFLAGS,
};

#[test]
fn all_build_presets_are_valid() {
    let presets = [
        FrontendBuildPreset::P,
        FrontendBuildPreset::D,
        FrontendBuildPreset::E4,
        FrontendBuildPreset::E5,
        FrontendBuildPreset::S,
        FrontendBuildPreset::W8,
        FrontendBuildPreset::W4,
        FrontendBuildPreset::T8,
        FrontendBuildPreset::T4,
    ];
    for p in presets {
        let cfg = FrontendTraceConfig::preset(p);
        assert!(
            cfg.validate().is_ok(),
            "preset {p:?} should validate: {:?}",
            cfg.validate()
        );
    }
    assert_eq!(FrontendTraceConfig::preset(FrontendBuildPreset::P).decode_width, DECODE_WIDTH_PARITY);
    assert_eq!(FrontendTraceConfig::preset(FrontendBuildPreset::W4).decode_width, DECODE_WIDTH_TRACE);
    assert_eq!(FrontendTraceConfig::preset(FrontendBuildPreset::T4).decode_width, DECODE_WIDTH_TRACE);
    assert_eq!(FrontendTraceConfig::preset(FrontendBuildPreset::T4).ftq_entries, FTQ_ENTRIES_PAIRED_MIN);
}

#[test]
fn legal_width_and_compatibility_combinations_pass() {
    for dw in 1..=MAX_WIDTH {
        let mut cfg = FrontendTraceConfig::preset(FrontendBuildPreset::T4);
        cfg.decode_width = dw;
        assert!(cfg.validate().is_ok(), "decode_width={dw} must be legal");
    }
    // Directed compatibility test: paired mode with SC off (4-stage TAGE).
    let mut paired_no_sc = FrontendTraceConfig::preset(FrontendBuildPreset::W8);
    paired_no_sc.sc_enable = false;
    paired_no_sc.predict_latency = 4;
    assert!(paired_no_sc.validate().is_ok());

    // Directed compatibility test: trace enabled with scalar Fetch.
    let mut trace_scalar_fetch = FrontendTraceConfig::preset(FrontendBuildPreset::S);
    trace_scalar_fetch.trace_enable = true;
    trace_scalar_fetch.tct_enable = true;
    assert!(trace_scalar_fetch.validate().is_ok());
}

#[test]
fn reject_paired_without_early_tage() {
    let mut no_early = FrontendTraceConfig::preset(FrontendBuildPreset::W8);
    no_early.early_ftq = false;
    no_early.sc_enable = false;
    no_early.predict_latency = 4;
    assert!(no_early.validate().is_err());

    let mut no_tage = FrontendTraceConfig::preset(FrontendBuildPreset::W8);
    no_tage.cpred_l2_tage = false;
    no_tage.sc_enable = false;
    assert!(no_tage.validate().is_err());

    let mut no_l2 = FrontendTraceConfig::preset(FrontendBuildPreset::W8);
    no_l2.l2_enable = false;
    assert!(no_l2.validate().is_err());
}

#[test]
fn reject_sc_without_early_tage_or_wrong_latency() {
    let mut sc_no_early = FrontendTraceConfig::preset(FrontendBuildPreset::E5);
    sc_no_early.early_ftq = false;
    assert!(sc_no_early.validate().is_err());

    let mut sc_no_tage = FrontendTraceConfig::preset(FrontendBuildPreset::E5);
    sc_no_tage.cpred_l2_tage = false;
    assert!(sc_no_tage.validate().is_err());

    let mut sc_lat4 = FrontendTraceConfig::preset(FrontendBuildPreset::E5);
    sc_lat4.predict_latency = 4;
    assert!(sc_lat4.validate().is_err());
}

#[test]
fn reject_short_ftq_and_impossible_depths() {
    // 5-stage paired requires >= 16 FTQ entries.
    let mut short_ftq = FrontendTraceConfig::preset(FrontendBuildPreset::W8);
    short_ftq.ftq_entries = 8;
    assert!(short_ftq.validate().is_err());

    // Non-power-of-two FTQ.
    let mut non_pow2_ftq = FrontendTraceConfig::preset(FrontendBuildPreset::W8);
    non_pow2_ftq.ftq_entries = 12;
    assert!(non_pow2_ftq.validate().is_err());

    // Short transport / skid.
    let mut short_skid = FrontendTraceConfig::preset(FrontendBuildPreset::W8);
    short_skid.skid_windows = 8;
    assert!(short_skid.validate().is_err());

    // Delivery queue not multiple of rename_width.
    let mut bad_dq = FrontendTraceConfig::preset(FrontendBuildPreset::T4);
    bad_dq.delivery_queue_depth = 20;
    assert!(bad_dq.validate().is_err());

    // Trace buffer smaller than one 2-bank entry (16).
    let mut small_tb = FrontendTraceConfig::preset(FrontendBuildPreset::T4);
    small_tb.trace_buffer_size = 8;
    assert!(small_tb.validate().is_err());

    // TraceCache non-power-of-two rowsPerBank.
    let mut bad_rows = FrontendTraceConfig::preset(FrontendBuildPreset::T4);
    bad_rows.trace_entries = 96; // 96 / (4*4) = 6 (not pow2)
    assert!(bad_rows.validate().is_err());

    // Checkpoint slots < 2 (needs boot + at least 1 snapshot).
    let mut bad_ckpt = FrontendTraceConfig::preset(FrontendBuildPreset::T4);
    bad_ckpt.checkpoint_slots = 1;
    assert!(bad_ckpt.validate().is_err());

    // Memory insert width < 2 (cannot hold atomic scalar store pair).
    let mut bad_mem_ins = FrontendTraceConfig::preset(FrontendBuildPreset::T4);
    bad_mem_ins.mem_insert_width = 1;
    assert!(bad_mem_ins.validate().is_err());

    // Dual fetch with insufficient ICache banking.
    let mut bad_ic = FrontendTraceConfig::preset(FrontendBuildPreset::D);
    bad_ic.icache_num_banks = 2;
    assert!(bad_ic.validate().is_err());

    // Decode width 0 or > max_width.
    let mut bad_dw = FrontendTraceConfig::preset(FrontendBuildPreset::T4);
    bad_dw.decode_width = 0;
    assert!(bad_dw.validate().is_err());
    bad_dw.decode_width = MAX_WIDTH + 1;
    assert!(bad_dw.validate().is_err());
}

#[test]
fn trace_template_112bit_roundtrip_and_reset_values() {
    let tpl = TraceTemplate {
        inst: 0xDEAD_BEEF,
        srcs: [
            TraceOperand { class: 0, index: 10 },
            TraceOperand { class: 1, index: 31 },
            TRACE_OPERAND_FFLAGS,
            TRACE_OPERAND_ABSENT,
        ],
        dests: [
            TraceOperand { class: 2, index: 7 },
            TRACE_OPERAND_FFLAGS,
        ],
        op_class: 29,
        category: 45,
        special_class: 11,
        ft_ordinal: 3,
        halfword_offset: 14,
        is_32bit: true,
        src_count: 3,
        dest_count: 2,
        controls: 0x5A3,
    };
    let packed = tpl.pack_112();
    assert_eq!(packed >> TRACE_TEMPLATE_WIDTH_BITS, 0, "must fit in 112 bits");
    assert_eq!(TraceTemplate::unpack_112(packed), tpl);

    // Check reset / empty constants.
    assert!(!FT_TOKEN_EMPTY.valid);
    assert!(!FT_CONFIRM_BUNDLE_EMPTY.valid);
    assert!(!FT_OVERRIDE_BUNDLE_EMPTY.valid);
    assert!(!FT_RETRY_BUNDLE_EMPTY.valid);
    assert!(!TCT_HINT_BUNDLE_EMPTY.valid);
    assert!(!TCT_FEEDBACK_BUNDLE_EMPTY.valid);
    assert!(!ICACHE_LINE_REF_EMPTY.valid);
    assert!(!ICACHE_TRACE_ACCESS_EXT_EMPTY.check_only);
    assert!(!ICACHE_MASK_SET_REQ_EMPTY.valid);
    assert_eq!(TRACE_CAPTURE_ACCEPT_EMPTY.rob_tag, ROB_TAG_NONE);
    assert_eq!(TRACE_CAPTURE_RETIRE_EMPTY.rob_tag, ROB_TAG_NONE);

    // Verify all 7 Phase 0A predeclared module shells are exported.
    assert!(nova::cl::pair_predict::PHASE_0A_SHELL);
    assert!(nova::cl::trace_confidence::PHASE_0A_SHELL);
    assert!(nova::cl::trace_directory::PHASE_0A_SHELL);
    assert!(nova::cl::trace_buffer::PHASE_0A_SHELL);
    assert!(nova::cl::delivery_queue::PHASE_0A_SHELL);
    assert!(nova::cl::trace_cache::PHASE_0A_SHELL);
    assert!(nova::cl::trace_builder::PHASE_0A_SHELL);
}
