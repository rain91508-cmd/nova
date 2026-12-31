//! Design parameters for the Nova O3 CL model, matching
//! `gem5/src/cpu/pyo3/pymtl3/o3/params.py`.

// ---- Pipeline widths & fetch geometry ----

pub const MAX_WIDTH: usize = 8;
pub const RENAME_WIDTH: usize = 8;
pub const INSERT_WIDTH: usize = if MAX_WIDTH < RENAME_WIDTH {
    MAX_WIDTH
} else {
    RENAME_WIDTH
};

pub const CACHE_BLK_SIZE: usize = 64;
pub const FT_SIZE: usize = (MAX_WIDTH * 4).next_power_of_two();
pub const FT_SIZE_SLOTS: usize = FT_SIZE / 2; // 2-byte granules
pub const FETCH_LOOKAHEAD_BYTES: usize = 4 * CACHE_BLK_SIZE;
pub const FETCH_PDB_ENTRIES: usize = FETCH_LOOKAHEAD_BYTES / FT_SIZE;
pub const FETCH_QUEUE_DEPTH: usize = 16;
pub const FTQ_ENTRIES: usize = 8;
/// Frontend spec section 2 `maxFTPerCycle`: 2 if `pairEnable`,
/// else 1. Pair and dual fetch are independent enables, so this
/// follows `PAIR_ENABLE_DEFAULT`, not `MAX_FETCH_REQ_PER_CYCLE`.
pub const MAX_FT_PER_CYCLE: usize = if PAIR_ENABLE_DEFAULT { 2 } else { 1 };
/// Frontend spec section 2 `maxFetchReqPerCycle`: 1 (scalar
/// or 2 (dual, shipped composed default). This is the composed-default
/// knob: flipping it drives fetch/ITLB lanes, ICache banks,
/// TWB, and response ring together through the conditional
/// constants below and the top-level generic defaults that read
/// them. Named `nova_run` modes pin their own geometry and do
/// not follow this knob.
pub const MAX_FETCH_REQ_PER_CYCLE: usize = 2;
const _: () = assert!(MAX_FETCH_REQ_PER_CYCLE == 1 || MAX_FETCH_REQ_PER_CYCLE == 2);
/// ICache conditional defaults (ICache spec section 2): dual-request
/// form banks 4 / TWB 8 / response ring 40; single form 1 / 4 / 36.
pub const ICACHE_NUM_BANKS: usize = if MAX_FETCH_REQ_PER_CYCLE == 2 { 4 } else { 1 };
pub const ICACHE_TWB_SIZE: usize = if MAX_FETCH_REQ_PER_CYCLE == 2 { 8 } else { 4 };
pub const ICACHE_RESP_DEPTH: usize = if MAX_FETCH_REQ_PER_CYCLE == 2 { 40 } else { 36 };
/// Bank-set split of the composed ICache geometry: 4 sets x 2
/// window halves = 8 half-sets spread over the banks, so the
/// total geometry is invariant between scalar and dual forms.
pub const ICACHE_BANK_SETS: usize = 8 / ICACHE_NUM_BANKS;
/// Instruction translation lanes (MMU spec section 3.3): one ITLB
/// port in the single-request form, two in the dual-request form.
pub const ITLB_LANES: usize = MAX_FETCH_REQ_PER_CYCLE;
/// Frontend spec section 2: equals `maxFTPerCycle`.
pub const MAX_TAKEN_PRED_PER_CYCLE: usize = MAX_FT_PER_CYCLE;

// ---- Core sizing ----

pub const MAX_THREADS: usize = 1;
pub const ROB_SIZE: usize = 192;
pub const IQ_SIZE: usize = 64;
pub const IQ_SIZE_INT: usize = 24;
pub const IQ_SIZE_FLOAT: usize = 12;
pub const IQ_SIZE_BRANCH: usize = 8;
pub const IQ_SIZE_VECTOR: usize = 8;
pub const IQ_SIZE_MEM: usize = 12;
pub const LQ_SIZE: usize = 32;
pub const SQ_SIZE: usize = 32;

pub const MAX_SRC_REGS: usize = 4;
pub const MAX_DEST_REGS: usize = 2;
pub const MAX_MISC_REGS: usize = 2;
pub const ALLOC_WIDTH: usize = MAX_WIDTH * MAX_DEST_REGS; // 16

// ---- Register counts & classes ----

pub const NUM_PHYS_INT_REGS: usize = 256;
pub const NUM_PHYS_FLOAT_REGS: usize = 256;
pub const NUM_PHYS_VEC_REGS: usize = 256;
pub const NUM_PHYS_VEC_ELEM_REGS: usize = 32;
pub const NUM_PHYS_VEC_PRED_REGS: usize = 32;
pub const NUM_PHYS_MAT_REGS: usize = 2;
pub const NUM_PHYS_CC_REGS: usize = 0;
pub const NUM_PHYS_FFLAGS_REGS: usize = 64;

pub const NUM_ARCH_INT_REGS: usize = 32;
pub const NUM_ARCH_FLOAT_REGS: usize = 32;
pub const NUM_ARCH_VEC_REGS: usize = 32;
pub const NUM_ARCH_VEC_ELEM_REGS: usize = 32;
pub const NUM_ARCH_VEC_PRED_REGS: usize = 32;
pub const NUM_ARCH_MAT_REGS: usize = 2;
pub const NUM_ARCH_CC_REGS: usize = 0;
pub const NUM_ARCH_FFLAGS_REGS: usize = 1;

pub const NUM_RENAMEABLE_CLASSES: usize = 8;
pub const NUM_REG_CLASSES: usize = 9;

pub const NUM_PHYS_REGS_PER_CLASS: [usize; NUM_RENAMEABLE_CLASSES] = [
    NUM_PHYS_INT_REGS,
    NUM_PHYS_FLOAT_REGS,
    NUM_PHYS_VEC_REGS,
    NUM_PHYS_VEC_ELEM_REGS,
    NUM_PHYS_VEC_PRED_REGS,
    NUM_PHYS_MAT_REGS,
    NUM_PHYS_CC_REGS,
    NUM_PHYS_FFLAGS_REGS,
];

pub const NUM_ARCH_REGS_PER_CLASS: [usize; NUM_RENAMEABLE_CLASSES] = [
    NUM_ARCH_INT_REGS,
    NUM_ARCH_FLOAT_REGS,
    NUM_ARCH_VEC_REGS,
    NUM_ARCH_VEC_ELEM_REGS,
    NUM_ARCH_VEC_PRED_REGS,
    NUM_ARCH_MAT_REGS,
    NUM_ARCH_CC_REGS,
    NUM_ARCH_FFLAGS_REGS,
];

// ---- Data widths ----

pub const INT_DATA_WIDTH: usize = 64;
pub const FLT_DATA_WIDTH: usize = 64;
pub const VEC_DATA_WIDTH: usize = crate::isa::gen::isa_config::VLEN;
pub const VEC_ELEM_DATA_WIDTH: usize = crate::isa::gen::isa_config::ELEN;
pub const VEC_PRED_DATA_WIDTH: usize = 64;
pub const MAT_DATA_WIDTH: usize = 128;
pub const CC_DATA_WIDTH: usize = 64;
pub const FFLAGS_DATA_WIDTH: usize = 64;
pub const MAX_DATA_WIDTH: usize = VEC_DATA_WIDTH;
pub const ALL_ONES_BYTE_ENABLE: u64 = (1u64 << (MAX_DATA_WIDTH / 8)) - 1;

// ---- Flat index layout (Spec §2.1 / ADR 0025) ----

pub const FLAT_INDEX_BASE_INT: usize = 0;
pub const FLAT_INDEX_BASE_FLOAT: usize = FLAT_INDEX_BASE_INT + NUM_PHYS_INT_REGS;
pub const FLAT_INDEX_BASE_VEC: usize = FLAT_INDEX_BASE_FLOAT + NUM_PHYS_FLOAT_REGS;
pub const FLAT_INDEX_BASE_VEC_ELEM: usize = FLAT_INDEX_BASE_VEC + NUM_PHYS_VEC_REGS;
pub const FLAT_INDEX_BASE_VEC_PRED: usize = FLAT_INDEX_BASE_VEC_ELEM + NUM_PHYS_VEC_ELEM_REGS;
pub const FLAT_INDEX_BASE_MAT: usize = FLAT_INDEX_BASE_VEC_PRED + NUM_PHYS_VEC_PRED_REGS;
pub const FLAT_INDEX_BASE_CC: usize = FLAT_INDEX_BASE_MAT + NUM_PHYS_MAT_REGS;
pub const FLAT_INDEX_BASE_FFLAGS: usize = FLAT_INDEX_BASE_CC + NUM_PHYS_CC_REGS;
pub const FLAT_INDEX_BASE_MISC: usize = FLAT_INDEX_BASE_FFLAGS + NUM_PHYS_FFLAGS_REGS;

pub const NUM_RENAMEABLE_PHYS_REGS: usize = NUM_PHYS_INT_REGS
    + NUM_PHYS_FLOAT_REGS
    + NUM_PHYS_VEC_REGS
    + NUM_PHYS_VEC_ELEM_REGS
    + NUM_PHYS_VEC_PRED_REGS
    + NUM_PHYS_MAT_REGS
    + NUM_PHYS_CC_REGS
    + NUM_PHYS_FFLAGS_REGS;

pub const NUM_PHYS_REGS: usize = NUM_RENAMEABLE_PHYS_REGS + MAX_MISC_REGS;

// ---- Issue / FU / Writeback widths (ADR-0057) ----

pub const ISSUE_WIDTH: usize = 8;
pub const ISSUE_WIDTH_INT: usize = 4;
pub const ISSUE_WIDTH_FLOAT: usize = 2;
pub const ISSUE_WIDTH_BRANCH: usize = 2;
pub const ISSUE_WIDTH_VECTOR: usize = 1;

pub const LOAD_PORTS: usize = 3;
pub const STORE_ADDR_PORTS: usize = 2;
pub const STORE_DATA_PORTS: usize = 2;
pub const LOAD_INSERT_PORTS: usize = 4;
pub const STORE_INSERT_PORTS: usize = 4;
pub const DEPENDENT_BROADCAST_WIDTH: usize = 4;
pub const VLOAD_PORTS: usize = 1;
pub const VSTORE_PORTS: usize = 1;
pub const DCACHE_READ_PORTS: usize = 3;
pub const DCACHE_WRITE_PORTS: usize = 1;
pub const DTLB_PORTS: usize = 5;
pub const RESPONSE_BUFFER_DEPTH: usize = 16; // spec 7 default; >= R x 4 (7.1)

pub const NUM_FUS_INT: usize = 6; // 4 IntALU + 1 IntMult + 1 IntDiv
pub const NUM_FUS_FLOAT: usize = 4; // 2 FPAdd + 1 FPMult + 1 FPDiv
pub const NUM_BRANCH_FUS: usize = 2;
pub const NUM_FUS_BRANCH: usize = 3; // 2 BranchFU + 1 CsrSFU
pub const NUM_FUS_VECTOR: usize = 3; // 2 VecALU + 1 VecMult
// DEV-S5b pipeline matching: 3 scalar load + 2 scalar STA +
// 1 vector load + 1 vector store AGU slots. The scalar STD data
// lane bypasses FUPool (execute_store_data) and has no AGU slot.
pub const NUM_FUS_MEM: usize = LOAD_PORTS + STORE_ADDR_PORTS + VLOAD_PORTS + VSTORE_PORTS; // 7 AGUs

pub const WRITEBACK_WIDTH_INT: usize = NUM_FUS_INT + DCACHE_READ_PORTS + 1; // 10
pub const WRITEBACK_WIDTH_FLOAT: usize = NUM_FUS_FLOAT + DCACHE_READ_PORTS; // 7
pub const WRITEBACK_WIDTH_VEC: usize = NUM_FUS_VECTOR + VLOAD_PORTS; // 4
pub const WRITEBACK_WIDTH_FFLAGS: usize = NUM_FUS_FLOAT; // 4
pub const WRITEBACK_WIDTH_VEC_ELEM: usize = ISSUE_WIDTH_VECTOR; // 1
pub const WRITEBACK_WIDTH_VEC_PRED: usize = ISSUE_WIDTH_VECTOR; // 1
pub const WRITEBACK_WIDTH_MAT: usize = ISSUE_WIDTH_VECTOR; // 1
pub const WRITEBACK_WIDTH_CC: usize = ISSUE_WIDTH_VECTOR; // 1
pub const WRITEBACK_WIDTH_CONTROL: usize = 2;

pub const WRITE_PORTS_INT: usize = WRITEBACK_WIDTH_INT;
pub const WRITE_PORTS_FLOAT: usize = WRITEBACK_WIDTH_FLOAT;
pub const WRITE_PORTS_VEC: usize = WRITEBACK_WIDTH_VEC;
pub const WRITE_PORTS_VEC_ELEM: usize = WRITEBACK_WIDTH_VEC_ELEM;
pub const WRITE_PORTS_VEC_PRED: usize = WRITEBACK_WIDTH_VEC_PRED;
pub const WRITE_PORTS_MAT: usize = WRITEBACK_WIDTH_MAT;
pub const WRITE_PORTS_CC: usize = WRITEBACK_WIDTH_CC;
pub const WRITE_PORTS_FFLAGS: usize = WRITEBACK_WIDTH_FFLAGS;

pub const READ_PORTS_INT: usize = ISSUE_WIDTH * MAX_SRC_REGS;
pub const READ_PORTS_FLOAT: usize = ISSUE_WIDTH * MAX_SRC_REGS;
pub const READ_PORTS_VEC: usize = ISSUE_WIDTH;
pub const READ_PORTS_VEC_ELEM: usize = ISSUE_WIDTH;
pub const READ_PORTS_VEC_PRED: usize = ISSUE_WIDTH;
pub const READ_PORTS_MAT: usize = ISSUE_WIDTH;
pub const READ_PORTS_CC: usize = ISSUE_WIDTH;
pub const READ_PORTS_FFLAGS: usize = if ISSUE_WIDTH_FLOAT < NUM_FUS_FLOAT {
    ISSUE_WIDTH_FLOAT
} else {
    NUM_FUS_FLOAT
};

// ---- Scoreboard sizing (ADR-0057 §7) ----

pub const SQUASH_WIDTH: usize = 8;
pub const SB_PENDING_UNSET_SIZE: usize = MAX_WIDTH * MAX_DEST_REGS;
pub const SB_PENDING_SQ_SET_SIZE: usize = SQUASH_WIDTH * MAX_DEST_REGS;
pub const SB_GET_REG_PORTS: usize = MAX_WIDTH * MAX_SRC_REGS;

pub const SB_WB_SET_PEAK_INT: usize = (NUM_FUS_INT + NUM_BRANCH_FUS + 1) + DCACHE_READ_PORTS; // 12
pub const SB_WB_SET_PEAK_FLOAT: usize = NUM_FUS_FLOAT + DCACHE_READ_PORTS; // 7
pub const SB_WB_SET_PEAK_VEC: usize = NUM_FUS_VECTOR + VLOAD_PORTS; // 4
pub const SB_WB_SET_PEAK_FFLAGS: usize = NUM_FUS_FLOAT + 1; // 5
pub const SB_WB_SET_PEAK_SMALL: usize = NUM_FUS_VECTOR; // 3
pub const SB_PENDING_WB_SET_SIZE: usize = SB_WB_SET_PEAK_INT
    + SB_WB_SET_PEAK_FLOAT
    + SB_WB_SET_PEAK_VEC
    + SB_WB_SET_PEAK_FFLAGS
    + 5 * SB_WB_SET_PEAK_SMALL; // 43

// ---- StoreSet predictor ----

pub const SSIT_SIZE: usize = 1024;
pub const SSIT_ASSOC: usize = 1;
pub const LFST_SIZE: usize = 1024;
pub const STORE_SET_CLEAR_PERIOD: u64 = 250_000;

// ---- Commit / Checkpoints / BPU ----

pub const COMMIT_WIDTH: usize = 8;
pub const SQUASH_CHECKPOINT_INTERVAL: usize = 16;
pub const FREE_IN_PROGRESS_BUF_DEPTH: usize = 384;
pub const CHECKPOINT_WINDOW_COUNT: usize = 4;
pub const ROB_PARTITION_SIZE: usize = (ROB_SIZE + MAX_THREADS - 1) / MAX_THREADS;
pub const MAX_CHECKPOINTS: usize =
    (CHECKPOINT_WINDOW_COUNT * ROB_PARTITION_SIZE - 1) / SQUASH_CHECKPOINT_INTERVAL;

pub const MAX_BPU_HISTORY_DEPTH: usize = 64;
pub const BPU_GHR_WIDTH: u32 = 20;
pub const CPRED_L1_COUNTERS: usize = 4096;
pub const CPRED_L1_BANKS: usize = 16;
pub const CPRED_L2_COUNTERS: usize = 8192;
pub const CPRED_L2_BANKS: usize = 32;
pub const CPRED_L1_TRAIN_BUF_DEPTH: usize = 2;
pub const CPRED_L2_TRAIN_BUF_DEPTH: usize = 4;
pub const RAS_DEPTH: usize = 32;
pub const BTB_ENTRIES: usize = 4096;
pub const BTB_WINDOWS: usize = 64;
pub const BTB_SETS: usize = 16;
pub const BTB_WAYS: usize = 4;
pub const BTB_L2_WAYS: usize = 4;
pub const BTB_TAG_BITS: usize = 16;
pub const IPRED_ENTRIES: usize = 256;
pub const IPRED_ASSOC: usize = 4;
pub const IPRED_SETS: usize = IPRED_ENTRIES / IPRED_ASSOC;

// ---- Cluster IDs & global IQ base offsets (ADR 0033 §1) ----

pub const CLUSTER_INT: usize = 0;
pub const CLUSTER_FLOAT: usize = 1;
pub const CLUSTER_BRANCH: usize = 2;
pub const CLUSTER_VECTOR: usize = 3;
pub const CLUSTER_MEM: usize = 4;
pub const NUM_CLUSTERS: usize = 5;

pub const CLUSTER_BASE_INT: usize = 0;
pub const CLUSTER_BASE_MEM: usize = 24;
pub const CLUSTER_BASE_BRANCH: usize = 36;
pub const CLUSTER_BASE_FLOAT: usize = 44;
pub const CLUSTER_BASE_VECTOR: usize = 56;

pub const ISS_LAT: usize = 1;
pub const L1_HIT_LAT: usize = 3;
pub const L2_HIT_LAT: usize = 10;

pub const MAX_OP_LATENCY: usize = 20;
pub const SQ_COMPLETE_POP_WIDTH: usize = 2;
pub const LRSC_RESERVATION_SET_SIZE_EXP: usize = 6;

// ---- Phase 0A: Two-taken BAC, decoded traces & wide delivery parameters ----
// Reference values from Frontend §§2–2.1, BACv2 §6.2b, TAGEv2 §4.6,
// ICache §4.8b, TraceCache §2, Decode §3, Rename §2, and Dispatch §§1–2.

/// Composed-default enables (Frontend spec section 2: early,
/// pair, and dual fetch are independent enables). The shipped
/// composed default is paired dual fetch: pair on, trace off,
/// and dual fetch follows the knob above. Scalar parity
/// remains available through explicit generics.
/// `nova_run` named modes are a separate, explicit selection;
/// its default mode is paired dual trace (T8).
pub const EARLY_FTQ_DEFAULT: bool = false;
pub const PAIR_ENABLE_DEFAULT: bool = true;
pub const DUAL_FETCH_DEFAULT: bool = MAX_FETCH_REQ_PER_CYCLE == 2;
pub const TRACE_ENABLE_DEFAULT: bool = false;

pub const DECODE_WIDTH_PARITY: usize = MAX_WIDTH;
pub const DECODE_WIDTH_TRACE: usize = 4;
pub const FTQ_ENTRIES_PAIRED_MIN: usize = 16;
pub const TRANSPORT_GROUPS_PAIRED: usize = 5;
pub const SKID_WINDOWS_PAIRED: usize = 10;

pub const LINE_GENERATION_WIDTH: usize = 8;
pub const TRACE_MASK_WIDTH: usize = 4;

pub const TCT_ENTRIES: usize = 512;
pub const TCT_READ_LANES: usize = 1;
pub const TCT_RETRY_PERIOD: usize = 16;
pub const TCT_THRESHOLD: usize = 8;
pub const TCT_FEEDBACK_DEPTH: usize = 4;

pub const SC_TABLES: usize = 3;
pub const SC_ENTRIES_PER_TABLE: usize = 1024;
pub const SC_THRESHOLD: i8 = 12;

pub const TRACE_ENTRIES: usize = 128;
pub const TRACE_WAYS: usize = 4;
pub const TRACE_NUM_TAG_BANKS: usize = 4;
pub const TRACE_MAX_VARIANTS_PER_PC: usize = 2;
pub const TRACE_MAX_FTS_PER_BANK: usize = 2;
pub const TRACE_MAX_FTS_TOTAL: usize = 2 * TRACE_MAX_FTS_PER_BANK;
pub const TRACE_BUFFER_SIZE: usize = 32;
pub const TRACE_BUFFER_ROWS: usize = TRACE_BUFFER_SIZE / RENAME_WIDTH;
pub const TRACE_CAPTURE_SIZE: usize = 32;
pub const TRACE_OVERLAP_COUNT: usize = 1;
pub const TRACE_TEMPLATE_WIDTH_BITS: usize = 112;

pub const DELIVERY_QUEUE_DEPTH: usize = 24;
pub const DELIVERY_CREDIT_DELAY: usize = 2;

pub const RENAME_CHECKPOINT_INTERVAL: usize = 16;
pub const RENAME_CHECKPOINT_SLOTS_INTEGRATED: usize = 8;
pub const ROB_ENTRIES_INTEGRATED: usize = 32;
pub const RECOVERY_WIDTH: usize = 8;

pub const DISPATCH_DEPTH: usize = 2 * RENAME_WIDTH;
pub const INT_INSERT_WIDTH: usize = 6;
pub const BRANCH_INSERT_WIDTH: usize = 3;
pub const FP_INSERT_WIDTH: usize = 4;
pub const VECTOR_INSERT_WIDTH: usize = 4;
pub const MEM_INSERT_WIDTH: usize = 6;

/// Named build matrix configurations from `docs/plans/2026-12-30-paired-frontend-trace-implementation.md`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrontendBuildPreset {
    /// P: Current final insertion (1/1, trace off, Decode 8) — parity anchor.
    P,
    /// D: Final insertion with dual Fetch service (1/2, trace off, Decode 8).
    D,
    /// E4: Early scalar 4-stage TAGE without SC (1/1, trace off, Decode 8).
    E4,
    /// E5: Early scalar 5-stage TAGE-SC (1/1, trace off, Decode 8).
    E5,
    /// S: Early paired 5-stage TAGE-SC with scalar Fetch (2/1, trace off, Decode 8).
    S,
    /// W8: Paired conventional control, 8-wide ordinary Decode (2/2, trace off).
    W8,
    /// W4: Paired conventional control, 4-wide ordinary Decode (2/2, trace off).
    W4,
    /// T8: Paired + decoded trace cache, 8-wide ordinary Decode (2/2, trace on).
    T8,
    /// T4: Paired + decoded trace cache, 4-wide ordinary Decode (2/2, trace on).
    T4,
}

/// Unified Phase 0A configuration contract spanning Frontend §§2–2.1,
/// BACv2 §6.2b, ICache §4.8b, TraceCache §2, Decode §3, Rename §2, and Dispatch §§1–2.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrontendTraceConfig {
    pub max_threads: usize,
    pub max_width: usize,
    pub l2_enable: bool,
    pub cpred_l2_tage: bool,
    pub predict_latency: usize,
    pub early_ftq: bool,
    pub pair_enable: bool,
    pub sc_enable: bool,
    pub dual_fetch: bool,
    pub trace_enable: bool,
    pub trace_vector_enable: bool,
    pub tct_enable: bool,
    pub max_ft_per_cycle: usize,
    pub max_taken_pred_per_cycle: usize,
    pub max_fetch_req_per_cycle: usize,
    pub ftq_entries: usize,
    pub transport_groups: usize,
    pub skid_windows: usize,
    pub icache_num_banks: usize,
    pub icache_twb_size: usize,
    pub icache_resp_depth: usize,
    pub itlb_lanes: usize,
    pub line_generation_width: usize,
    pub trace_mask_width: usize,
    pub tct_entries: usize,
    pub tct_read_lanes: usize,
    pub tct_retry_period: usize,
    pub tct_threshold: usize,
    pub tct_feedback_depth: usize,
    pub trace_entries: usize,
    pub trace_ways: usize,
    pub trace_num_tag_banks: usize,
    pub trace_max_variants_per_pc: usize,
    pub trace_max_fts_per_bank: usize,
    pub trace_buffer_size: usize,
    pub capture_size: usize,
    pub overlap_count: usize,
    pub decode_width: usize,
    pub rename_width: usize,
    pub delivery_queue_depth: usize,
    pub delivery_credit_delay: usize,
    pub rob_entries: usize,
    pub checkpoint_interval: usize,
    pub checkpoint_slots: usize,
    pub recovery_width: usize,
    pub dispatch_depth: usize,
    pub int_insert_width: usize,
    pub branch_insert_width: usize,
    pub fp_insert_width: usize,
    pub vector_insert_width: usize,
    pub mem_insert_width: usize,
}

impl FrontendTraceConfig {
    /// Construct a legal build preset from the implementation plan matrix.
    pub const fn preset(preset: FrontendBuildPreset) -> Self {
        let mut cfg = Self {
            max_threads: MAX_THREADS,
            max_width: MAX_WIDTH,
            l2_enable: true,
            cpred_l2_tage: true,
            predict_latency: 4,
            early_ftq: false,
            pair_enable: false,
            sc_enable: false,
            dual_fetch: false,
            trace_enable: false,
            trace_vector_enable: true,
            tct_enable: false,
            max_ft_per_cycle: 1,
            max_taken_pred_per_cycle: 1,
            max_fetch_req_per_cycle: 1,
            ftq_entries: FTQ_ENTRIES,
            transport_groups: 4,
            skid_windows: 4,
            icache_num_banks: 1,
            icache_twb_size: 4,
            icache_resp_depth: 36,
            itlb_lanes: 1,
            line_generation_width: LINE_GENERATION_WIDTH,
            trace_mask_width: TRACE_MASK_WIDTH,
            tct_entries: TCT_ENTRIES,
            tct_read_lanes: TCT_READ_LANES,
            tct_retry_period: TCT_RETRY_PERIOD,
            tct_threshold: TCT_THRESHOLD,
            tct_feedback_depth: TCT_FEEDBACK_DEPTH,
            trace_entries: TRACE_ENTRIES,
            trace_ways: TRACE_WAYS,
            trace_num_tag_banks: TRACE_NUM_TAG_BANKS,
            trace_max_variants_per_pc: TRACE_MAX_VARIANTS_PER_PC,
            trace_max_fts_per_bank: TRACE_MAX_FTS_PER_BANK,
            trace_buffer_size: TRACE_BUFFER_SIZE,
            capture_size: TRACE_CAPTURE_SIZE,
            overlap_count: TRACE_OVERLAP_COUNT,
            decode_width: DECODE_WIDTH_PARITY,
            rename_width: RENAME_WIDTH,
            delivery_queue_depth: DELIVERY_QUEUE_DEPTH,
            delivery_credit_delay: DELIVERY_CREDIT_DELAY,
            rob_entries: ROB_ENTRIES_INTEGRATED,
            checkpoint_interval: RENAME_CHECKPOINT_INTERVAL,
            checkpoint_slots: RENAME_CHECKPOINT_SLOTS_INTEGRATED,
            recovery_width: RECOVERY_WIDTH,
            dispatch_depth: DISPATCH_DEPTH,
            int_insert_width: INT_INSERT_WIDTH,
            branch_insert_width: BRANCH_INSERT_WIDTH,
            fp_insert_width: FP_INSERT_WIDTH,
            vector_insert_width: VECTOR_INSERT_WIDTH,
            mem_insert_width: MEM_INSERT_WIDTH,
        };
        match preset {
            FrontendBuildPreset::P => {}
            FrontendBuildPreset::D => {
                cfg.dual_fetch = true;
                cfg.max_fetch_req_per_cycle = 2;
                cfg.icache_num_banks = 4;
                cfg.icache_twb_size = 8;
                cfg.icache_resp_depth = 40;
                cfg.itlb_lanes = 2;
            }
            FrontendBuildPreset::E4 => {
                cfg.early_ftq = true;
            }
            FrontendBuildPreset::E5 => {
                cfg.early_ftq = true;
                cfg.sc_enable = true;
                cfg.predict_latency = 5;
                cfg.transport_groups = TRANSPORT_GROUPS_PAIRED;
                cfg.skid_windows = 5;
            }
            FrontendBuildPreset::S => {
                cfg.early_ftq = true;
                cfg.pair_enable = true;
                cfg.sc_enable = true;
                cfg.predict_latency = 5;
                cfg.max_ft_per_cycle = 2;
                cfg.max_taken_pred_per_cycle = 2;
                cfg.ftq_entries = FTQ_ENTRIES_PAIRED_MIN;
                cfg.transport_groups = TRANSPORT_GROUPS_PAIRED;
                cfg.skid_windows = SKID_WINDOWS_PAIRED;
            }
            FrontendBuildPreset::W8 => {
                cfg.early_ftq = true;
                cfg.pair_enable = true;
                cfg.sc_enable = true;
                cfg.dual_fetch = true;
                cfg.predict_latency = 5;
                cfg.max_ft_per_cycle = 2;
                cfg.max_taken_pred_per_cycle = 2;
                cfg.max_fetch_req_per_cycle = 2;
                cfg.ftq_entries = FTQ_ENTRIES_PAIRED_MIN;
                cfg.transport_groups = TRANSPORT_GROUPS_PAIRED;
                cfg.skid_windows = SKID_WINDOWS_PAIRED;
                cfg.icache_num_banks = 4;
                cfg.icache_twb_size = 8;
                cfg.icache_resp_depth = 40;
                cfg.itlb_lanes = 2;
            }
            FrontendBuildPreset::W4 => {
                cfg = Self::preset(FrontendBuildPreset::W8);
                cfg.decode_width = DECODE_WIDTH_TRACE;
            }
            FrontendBuildPreset::T8 => {
                cfg = Self::preset(FrontendBuildPreset::W8);
                cfg.trace_enable = true;
                cfg.tct_enable = true;
            }
            FrontendBuildPreset::T4 => {
                cfg = Self::preset(FrontendBuildPreset::T8);
                cfg.decode_width = DECODE_WIDTH_TRACE;
            }
        }
        cfg
    }

    /// Minimum legal FTQ entry count per Frontend §2.
    pub const fn min_ftq_entries(&self) -> usize {
        if self.l2_enable {
            (self.predict_latency * self.max_ft_per_cycle).next_power_of_two()
        } else {
            1
        }
    }

    /// Validate all structural, width, depth and compatibility constraints.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.max_threads == 0 || !self.max_threads.is_power_of_two() {
            return Err("max_threads must be a positive power of two");
        }
        if self.max_width == 0 {
            return Err("max_width must be positive");
        }
        let expected_ft = if self.pair_enable { 2 } else { 1 };
        if self.max_ft_per_cycle != expected_ft {
            return Err("max_ft_per_cycle must equal 2 when pair_enable else 1");
        }
        if self.max_taken_pred_per_cycle != self.max_ft_per_cycle {
            return Err("max_taken_pred_per_cycle must equal max_ft_per_cycle");
        }
        let expected_fetch = if self.dual_fetch { 2 } else { 1 };
        if self.max_fetch_req_per_cycle != expected_fetch
            || (self.max_fetch_req_per_cycle != 1 && self.max_fetch_req_per_cycle != 2)
        {
            return Err("max_fetch_req_per_cycle must be 2 when dual_fetch else 1");
        }
        if self.early_ftq && !self.l2_enable {
            return Err("early_ftq requires l2_enable");
        }
        if self.pair_enable && (!self.early_ftq || !self.l2_enable || !self.cpred_l2_tage) {
            return Err("pair_enable requires early_ftq, l2_enable, and TAGE L2");
        }
        if self.sc_enable && (!self.early_ftq || !self.l2_enable || !self.cpred_l2_tage) {
            return Err("sc_enable requires early_ftq, l2_enable, and TAGE L2");
        }
        if self.l2_enable {
            if self.cpred_l2_tage {
                let expected_lat = if self.sc_enable { 5 } else { 4 };
                if self.predict_latency != expected_lat {
                    return Err("TAGE predict_latency must be 4 (SC off) or 5 (SC on)");
                }
            } else if self.predict_latency < 2 || self.predict_latency > u8::MAX as usize {
                return Err("multi-cycle predict_latency must be in 2..=255");
            }
        }
        if self.ftq_entries == 0 || !self.ftq_entries.is_power_of_two() {
            return Err("ftq_entries must be a positive power of two");
        }
        if self.ftq_entries < self.min_ftq_entries() {
            return Err("ftq_entries below minimum next_power_of_two(predict_latency * max_ft_per_cycle)");
        }
        if self.l2_enable && self.transport_groups < self.predict_latency {
            return Err("transport_groups must be at least predict_latency");
        }
        if self.l2_enable && self.skid_windows < self.predict_latency * self.max_ft_per_cycle {
            return Err("skid_windows must be at least predict_latency * max_ft_per_cycle");
        }
        if self.dual_fetch {
            if self.icache_num_banks < 4 || !self.icache_num_banks.is_power_of_two() {
                return Err("dual_fetch requires at least 4 power-of-two ICache banks");
            }
            if self.icache_twb_size < 8 || self.icache_resp_depth < 40 || self.itlb_lanes != 2 {
                return Err("dual_fetch requires TWB >= 8, resp_depth >= 40, and itlb_lanes == 2");
            }
        } else if self.icache_num_banks == 0 || self.icache_twb_size == 0 || self.icache_resp_depth == 0 || self.itlb_lanes != 1 {
            return Err("scalar fetch requires positive ICache depths and itlb_lanes == 1");
        }
        if self.decode_width == 0 || self.decode_width > self.max_width {
            return Err("decode_width must be in 1..=max_width");
        }
        if self.rename_width != self.max_width {
            return Err("rename_width must equal max_width");
        }
        if self.delivery_queue_depth == 0 || self.delivery_queue_depth % self.rename_width != 0 {
            return Err("delivery_queue_depth must be a positive multiple of rename_width");
        }
        if self.delivery_credit_delay == 0 {
            return Err("delivery_credit_delay must be positive");
        }
        if self.rob_entries == 0 || self.checkpoint_interval == 0 || self.checkpoint_slots < 2 || self.recovery_width == 0 {
            return Err("invalid ROB or checkpoint sizing (checkpoint_slots must be >= 2)");
        }
        if self.dispatch_depth < self.rename_width {
            return Err("dispatch_depth must be at least rename_width");
        }
        if self.int_insert_width == 0 || self.int_insert_width > IQ_SIZE_INT
            || self.branch_insert_width == 0 || self.branch_insert_width > IQ_SIZE_BRANCH
            || self.fp_insert_width == 0 || self.fp_insert_width > IQ_SIZE_FLOAT
            || self.vector_insert_width == 0 || self.vector_insert_width > IQ_SIZE_VECTOR
            || self.mem_insert_width < 2 || self.mem_insert_width > IQ_SIZE_MEM
        {
            return Err("dispatch insert width out of legal IQ bounds");
        }
        if self.line_generation_width == 0 || self.trace_mask_width == 0 || !self.trace_mask_width.is_power_of_two() {
            return Err("invalid ICache line_generation_width or trace_mask_width");
        }
        if self.tct_entries < 32 || !self.tct_entries.is_power_of_two()
            || (self.tct_read_lanes != 1 && self.tct_read_lanes != 2)
            || self.tct_retry_period == 0 || self.tct_threshold == 0 || self.tct_feedback_depth == 0
        {
            return Err("invalid TCT configuration");
        }
        if self.trace_num_tag_banks == 0 || !self.trace_num_tag_banks.is_power_of_two()
            || self.trace_ways == 0
            || self.trace_max_variants_per_pc == 0 || self.trace_max_variants_per_pc > self.trace_ways
            || self.trace_max_fts_per_bank == 0 || self.trace_max_fts_per_bank > 4
        {
            return Err("invalid TraceCache directory geometry");
        }
        let denom = self.trace_num_tag_banks.saturating_mul(self.trace_ways);
        if denom == 0 || self.trace_entries == 0 || self.trace_entries % denom != 0 {
            return Err("trace_entries must divide evenly by trace_num_tag_banks * trace_ways");
        }
        let rows_per_bank = self.trace_entries / denom;
        if rows_per_bank == 0 || !rows_per_bank.is_power_of_two() {
            return Err("TraceCache rowsPerBank must be a positive power of two");
        }
        if self.trace_buffer_size == 0
            || self.trace_buffer_size % self.rename_width != 0
            || self.trace_buffer_size < 2 * self.rename_width
        {
            return Err("trace_buffer_size must be a multiple of rename_width and hold one full 2-bank entry");
        }
        if self.capture_size < 2 * self.rename_width {
            return Err("capture_size must hold at least one complete 2-bank trace entry");
        }
        Ok(())
    }

    pub fn assert_valid(&self) {
        if let Err(msg) = self.validate() {
            panic!("invalid FrontendTraceConfig: {msg}");
        }
    }
}
