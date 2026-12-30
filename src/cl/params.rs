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
pub const MAX_FT_PER_CYCLE: usize = 1;
/// Frontend spec section 2 `maxFetchReqPerCycle`: 1 (parity) or 2 (dual).
pub const MAX_FETCH_REQ_PER_CYCLE: usize = 1;
const _: () = assert!(MAX_FETCH_REQ_PER_CYCLE == 1 || MAX_FETCH_REQ_PER_CYCLE == 2);
/// ICache conditional defaults (ICache spec section 2): dual-request
/// form banks 4 / TWB 8 / response ring 40; single form 1 / 4 / 36.
pub const ICACHE_NUM_BANKS: usize = if MAX_FETCH_REQ_PER_CYCLE == 2 { 4 } else { 1 };
pub const ICACHE_TWB_SIZE: usize = if MAX_FETCH_REQ_PER_CYCLE == 2 { 8 } else { 4 };
pub const ICACHE_RESP_DEPTH: usize = if MAX_FETCH_REQ_PER_CYCLE == 2 { 40 } else { 36 };
/// Instruction translation lanes (MMU spec section 3.3): one ITLB
/// port in the single-request form, two in the dual-request form.
pub const ITLB_LANES: usize = MAX_FETCH_REQ_PER_CYCLE;
pub const MAX_TAKEN_PRED_PER_CYCLE: usize = 1;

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
