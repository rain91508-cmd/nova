//! TageV2CL: 8-table banked TAGE v2 predictor & 4-stage pipeline,
//! converted from `tage_v2_cl.py` (BPU §1.6.2a).
//!
//! Geometry & laws:
//! - 8 tagged tables (`1024` entries, 12-bit tag, 2-bit counter, 2-bit useful)
//!   + 1 base table (`1024` 2-bit counters), `32` banks, 4-entry FIFO write
//!   buffer per `(array, bank)` with atomic all-or-nothing enqueue (ADR-0050 D3/D5).
//! - History ladder `[4, 8, 16, 32, 64, 128, 256, 400]` over `Bits<400>` raw
//!   path register `P` (`path_front` / `path_lookahead`).
//! - 4-stage pipeline: stage 1 index/tag formation (uses pre-advance lookahead),
//!   stage 2 banked table read (with write-buffer bypass), stage 3 provider/alt
//!   select, held until `window_result_req` consumes it; `flush_pipeline` clears
//!   in-flight stages while admitting a same-cycle post-flush `window_at`.
//! - Resolve training: provider & base step every time, useful moves only on
//!   provider/alt disagreement, mispredict allocates up to 2 longest non-provider
//!   not-useful tables (`uroom`), D6 saturation exemption withholds ONLY the
//!   tagged provider's counter write on correct predictions.

use crate::cl::params::FT_SIZE_SLOTS;
use crate::cl::types::{
    PredSide, SlotPrediction, TageCheckpoint, TageWindowResult, SLOT_PRED_EMPTY,
    TAGE_WINDOW_RESULT_EMPTY,
};
use ratchet::{cl_component, cl_impl, Bits, ClTrace, Pending, PendingBatch};

pub const TAGE_NUM_TABLES: usize = 8;
pub const TAGE_HIST_LENGTHS: [usize; TAGE_NUM_TABLES] = [4, 8, 16, 32, 64, 128, 256, 400];
pub const TAGE_PATH_BITS: usize = 400;
pub const TAGE_INST_BITS: usize = 10;
pub const TAGE_TAGGED_TABLES: usize = 1024;
pub const TAGE_BANKS: usize = 32;
pub const TAGE_TAG_BITS: usize = 12;
pub const TAGE_TAG_MASK: u16 = 0x0FFF;
pub const TAGE_BANK_BITS: u32 = 5;
pub const TAGE_WITHIN_SLOTS: usize = 32;
pub const TAGE_COUNTER_MAX: u8 = 3;
pub const TAGE_USEFUL_MAX: u8 = 3;
pub const TAGE_TRAIN_BUF_DEPTH: usize = 4;
pub const TAGE_BASE_ARRAY: usize = TAGE_NUM_TABLES;
pub const TAGE_NUM_ARRAYS: usize = TAGE_NUM_TABLES + 1;
pub const TAGE_MAX_WRITES: usize = 4; // provider + base + up to 2 allocations

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TageEntry {
    pub valid: bool,
    pub tag: u16,
    pub counter: u8,
    pub useful: u8,
}

pub const TAGE_ENTRY_INVALID: TageEntry = TageEntry {
    valid: false,
    tag: 0,
    counter: 0,
    useful: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TageBufSlot {
    pub valid: bool,
    pub index: usize,
    pub entry: TageEntry,
    pub base_val: u8,
}

pub const TAGE_BUF_EMPTY: TageBufSlot = TageBufSlot {
    valid: false,
    index: 0,
    entry: TAGE_ENTRY_INVALID,
    base_val: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TagePendingWrite {
    pub valid: bool,
    pub array: usize,
    pub index: usize,
    pub entry: TageEntry,
    pub base_val: u8,
}

pub const TAGE_PENDING_WRITE_EMPTY: TagePendingWrite = TagePendingWrite {
    valid: false,
    array: 0,
    index: 0,
    entry: TAGE_ENTRY_INVALID,
    base_val: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TageTrainResult {
    pub accepted: bool,
    pub uroom: usize,
    pub write_count: usize,
}

pub const TAGE_TRAIN_RESULT_EMPTY: TageTrainResult = TageTrainResult {
    accepted: false,
    uroom: 0,
    write_count: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TageTrainReq {
    pub valid: bool,
    pub key: u64,
    pub taken: bool,
    pub predicted_taken: bool,
    pub h_i: [u16; TAGE_NUM_TABLES],
    pub use_snapshot: bool,
    pub provider: PredSide,
    pub alternate: PredSide,
    pub base_index: usize,
    pub d6_sat: bool,
    pub sc_ghr: u64,
    pub sc_participated: bool,
    pub sc_low_margin: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TageWindowReq {
    pub keys: [u64; FT_SIZE_SLOTS],
    pub count: usize,
    pub h_i: [u16; TAGE_NUM_TABLES],
    pub path_mode: bool,
    pub branch_keys: [u64; FT_SIZE_SLOTS],
    pub branch_count: usize,
    pub ghr: u64,
    pub b_valid: bool,
    pub b_keys: [u64; FT_SIZE_SLOTS],
    pub b_count: usize,
    pub b_branch_keys: [u64; FT_SIZE_SLOTS],
    pub b_branch_count: usize,
    pub b_ghr: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TageStage1Req {
    pub count: usize,
    pub keys: [u64; FT_SIZE_SLOTS],
    pub ghr: u64,
    pub indices: [[usize; TAGE_NUM_TABLES]; FT_SIZE_SLOTS],
    pub tags: [[u16; TAGE_NUM_TABLES]; FT_SIZE_SLOTS],
    pub base_indices: [usize; FT_SIZE_SLOTS],
    pub h_i: [u16; TAGE_NUM_TABLES],
    pub id: u64,
}

pub const TAGE_STAGE1_EMPTY: TageStage1Req = TageStage1Req {
    count: 0,
    keys: [0; FT_SIZE_SLOTS],
    ghr: 0,
    indices: [[0; TAGE_NUM_TABLES]; FT_SIZE_SLOTS],
    tags: [[0; TAGE_NUM_TABLES]; FT_SIZE_SLOTS],
    base_indices: [0; FT_SIZE_SLOTS],
    h_i: [0; TAGE_NUM_TABLES],
    id: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TageSlotReads {
    pub table_indices: [usize; TAGE_NUM_TABLES],
    pub table_tags: [u16; TAGE_NUM_TABLES],
    pub table_entries: [TageEntry; TAGE_NUM_TABLES],
    pub base_index: usize,
    pub base_counter: u8,
}

pub const TAGE_SLOT_READS_EMPTY: TageSlotReads = TageSlotReads {
    table_indices: [0; TAGE_NUM_TABLES],
    table_tags: [0; TAGE_NUM_TABLES],
    table_entries: [TAGE_ENTRY_INVALID; TAGE_NUM_TABLES],
    base_index: 0,
    base_counter: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TageStage2Reads {
    pub count: usize,
    pub keys: [u64; FT_SIZE_SLOTS],
    pub ghr: u64,
    pub slots: [TageSlotReads; FT_SIZE_SLOTS],
    pub h_i: [u16; TAGE_NUM_TABLES],
    pub id: u64,
}

pub const TAGE_STAGE2_EMPTY: TageStage2Reads = TageStage2Reads {
    count: 0,
    keys: [0; FT_SIZE_SLOTS],
    ghr: 0,
    slots: [TAGE_SLOT_READS_EMPTY; FT_SIZE_SLOTS],
    h_i: [0; TAGE_NUM_TABLES],
    id: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TageFinalizePathReq {
    pub keys: [u64; FT_SIZE_SLOTS],
    pub count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct TageSquashPathReq {
    pub ckpt: TageCheckpoint,
    pub leading_keys: [u64; FT_SIZE_SLOTS],
    pub leading_count: usize,
    pub z_key: u64,
}

#[ratchet::cl_pure]
pub mod pure {
    use super::{
        TageCheckpoint, TageSlotReads, TAGE_BANKS, TAGE_BANK_BITS, TAGE_COUNTER_MAX,
        TAGE_INST_BITS, TAGE_NUM_TABLES, TAGE_TAG_MASK, TAGE_USEFUL_MAX,
        TAGE_WITHIN_SLOTS,
    };
    use crate::cl::bimodal_v2::SLOT_FOLD_MASK;
    use crate::cl::types::{PredSide, SlotPrediction, PRED_SIDE_BASE, TAGE_CKPT_EMPTY};
    use ratchet::Bits;

    pub fn path_push(path: Bits<400>, key: u64) -> Bits<400> {
        (path << TAGE_INST_BITS) | Bits::<400>::from_u64(key & 0x3FF)
    }

    pub fn path_fold(path: Bits<400>, length: usize) -> u16 {
        let mut h: u64 = 0;
        let slices = (length + TAGE_INST_BITS - 1) / TAGE_INST_BITS;
        let mut s = 0;
        while s < slices {
            let rem = length - TAGE_INST_BITS * s;
            let width = if rem < TAGE_INST_BITS {
                rem
            } else {
                TAGE_INST_BITS
            };
            let mask = (1u64.wrapping_shl(width as u32)).wrapping_sub(1);
            let shifted = path >> (TAGE_INST_BITS * s);
            h ^= shifted.to_u64() & mask;
            s += 1;
        }
        (h & 0x3FF) as u16
    }

    pub fn path_folds(path: Bits<400>) -> [u16; TAGE_NUM_TABLES] {
        [
            path_fold(path, 4),
            path_fold(path, 8),
            path_fold(path, 16),
            path_fold(path, 32),
            path_fold(path, 64),
            path_fold(path, 128),
            path_fold(path, 256),
            path_fold(path, 400),
        ]
    }

    pub fn rotl10(value: u16, amount: usize) -> u16 {
        let amt = amount % TAGE_INST_BITS;
        let v = value & 0x3FF;
        if amt == 0 {
            v
        } else {
            ((v.wrapping_shl(amt as u32)) | (v.wrapping_shr((TAGE_INST_BITS - amt) as u32)))
                & 0x3FF
        }
    }

    pub fn slot_fold(key: u64) -> u64 {
        if ((key >> 1) & 1) != 0 {
            SLOT_FOLD_MASK % (TAGE_WITHIN_SLOTS as u64)
        } else {
            0
        }
    }

    /// ADR-0050 R10 raw PC bank field at 32 banks.
    pub fn tage_bank(key: u64) -> usize {
        let slot = key >> 1;
        let group = key >> 2;
        let top = TAGE_BANKS >> 1;
        ((group as usize) ^ (((slot & 1) as usize) * top)) & (TAGE_BANKS - 1)
    }

    pub fn tage_within(key: u64, h_i: u16) -> usize {
        (((key >> 2) ^ slot_fold(key) ^ (h_i as u64)) as usize) % TAGE_WITHIN_SLOTS
    }

    pub fn tage_index(key: u64, h_i: u16) -> usize {
        (tage_within(key, h_i).wrapping_shl(TAGE_BANK_BITS)) | tage_bank(key)
    }

    pub fn tage_tag(key: u64, g_i: u16) -> u16 {
        (((key >> 2) ^ (g_i as u64)) as u16) & TAGE_TAG_MASK
    }

    pub fn tage_base_index(key: u64) -> usize {
        let within_b = (((key >> 2) ^ slot_fold(key)) as usize) % TAGE_WITHIN_SLOTS;
        (within_b.wrapping_shl(TAGE_BANK_BITS)) | tage_bank(key)
    }

    pub fn counter_step(value: u8, taken: bool) -> u8 {
        if taken {
            if value >= TAGE_COUNTER_MAX {
                TAGE_COUNTER_MAX
            } else {
                value + 1
            }
        } else if value == 0 {
            0
        } else {
            value - 1
        }
    }

    pub fn useful_step(value: u8, inc: bool) -> u8 {
        if inc {
            if value >= TAGE_USEFUL_MAX {
                TAGE_USEFUL_MAX
            } else {
                value + 1
            }
        } else if value == 0 {
            0
        } else {
            value - 1
        }
    }

    pub fn checkpoint_alloc(p: Bits<400>, ghr: u32) -> TageCheckpoint {
        TageCheckpoint {
            p,
            h_i: path_folds(p),
            ghr: ghr & 0x000F_FFFF,
            provider: PRED_SIDE_BASE,
            alternate: PRED_SIDE_BASE,
            sat: false,
            base_pred: 0,
            base_index: 0,
            sc_participated: false,
            sc_low_margin: false,
            valid: true,
        }
    }

    pub fn checkpoint_terminal(ckpt: TageCheckpoint, slot: SlotPrediction) -> TageCheckpoint {
        TageCheckpoint {
            p: ckpt.p,
            h_i: ckpt.h_i,
            ghr: ckpt.ghr,
            provider: slot.provider,
            alternate: slot.alternate,
            sat: slot.sat,
            base_pred: slot.base_pred,
            base_index: slot.base_index,
            sc_participated: slot.sc_participated,
            sc_low_margin: slot.sc_low_margin,
            valid: ckpt.valid,
        }
    }

    pub fn corrective_path(
        ckpt: TageCheckpoint,
        leading_keys: [u64; 16],
        leading_count: usize,
        z_key: u64,
    ) -> Bits<400> {
        let mut p = ckpt.p;
        let n = if leading_count > 16 { 16 } else { leading_count };
        let mut i = 0;
        while i < n {
            p = path_push(p, leading_keys[i]);
            i += 1;
        }
        path_push(p, z_key)
    }

    pub fn select_slot_reads(reads: TageSlotReads) -> SlotPrediction {
        let mut found_prov = false;
        let mut found_alt = false;
        let mut provider = PRED_SIDE_BASE;
        let mut alternate = PRED_SIDE_BASE;
        let mut value = reads.base_counter;

        let mut t = TAGE_NUM_TABLES;
        while t > 0 {
            t -= 1;
            let entry = reads.table_entries[t];
            if entry.valid && entry.tag == reads.table_tags[t] {
                let side = PredSide {
                    tagged: true,
                    table: t as u8,
                    index: reads.table_indices[t] as u16,
                    tag: reads.table_tags[t],
                    useful: entry.useful,
                };
                if !found_prov {
                    provider = side;
                    value = entry.counter;
                    found_prov = true;
                } else if !found_alt {
                    alternate = side;
                    found_alt = true;
                }
            }
        }
        let sat = if value >= 2 { value == 3 } else { value == 0 };
        let base_pred = if reads.base_counter >= 2 { 1 } else { 0 };
        SlotPrediction {
            value,
            provider,
            alternate,
            sat,
            base_pred,
            base_index: reads.base_index as u16,
            sc_participated: false,
            sc_low_margin: false,
        }
    }

    pub fn empty_ckpt() -> TageCheckpoint {
        TAGE_CKPT_EMPTY
    }

    // ---- Phase 1D SC pure helpers ----
    use super::{
        ScSlotResult, SC_FLIP_THRESHOLD, SC_HIST_LENGTHS, SC_MAX_VAL, SC_MIN_VAL, SC_NUM_TABLES,
        SC_SLOT_RESULT_EMPTY,
    };

    pub fn sc_ghr_fold(ghr: u64, len: usize) -> usize {
        if len == 0 {
            return 0;
        }
        let mask = if len >= 64 {
            u64::MAX
        } else {
            (1u64.wrapping_shl(len as u32)).wrapping_sub(1)
        };
        let mut rem = ghr & mask;
        let mut fold = 0u64;
        let mut bits_left = len;
        while bits_left > 0 {
            fold ^= rem & 0x1F;
            rem = rem.wrapping_shr(5);
            bits_left = bits_left.saturating_sub(5);
        }
        (fold & 0x1F) as usize
    }

    pub fn sc_index(key: u64, ghr: u64, table: usize) -> usize {
        let len = SC_HIST_LENGTHS[table % SC_NUM_TABLES];
        let fold = sc_ghr_fold(ghr, len);
        let group = (key.wrapping_shr(2)) as usize;
        let sfold = slot_fold(key) as usize;
        let within = (group ^ sfold ^ fold) & 31;
        let bank = tage_bank(key);
        (within.wrapping_shl(TAGE_BANK_BITS)) | bank
    }

    pub fn sc_step(cur: i8, taken: bool) -> i8 {
        if taken {
            if cur < SC_MAX_VAL { cur.wrapping_add(1) } else { SC_MAX_VAL }
        } else if cur > SC_MIN_VAL {
            cur.wrapping_sub(1)
        } else {
            SC_MIN_VAL
        }
    }

    /// Evaluate SC partial sum and weak-provider flip rule (TAGEv2 §4.6).
    pub fn eval_sc_slot(
        provider_counter: u8,
        c0: i8,
        c1: i8,
        c2: i8,
        indices: [u16; SC_NUM_TABLES],
    ) -> ScSlotResult {
        let raw_taken = provider_counter >= 2;
        let weak = provider_counter == 1 || provider_counter == 2;
        let prov_term = 4i16.wrapping_mul(2i16.wrapping_mul(provider_counter as i16).wrapping_sub(3));
        let score = (c0 as i16)
            .wrapping_add(c1 as i16)
            .wrapping_add(c2 as i16)
            .wrapping_add(prov_term);
        let abs_score = if score < 0 { score.wrapping_neg() } else { score };
        let low_margin = abs_score < SC_FLIP_THRESHOLD;
        let sc_favors_taken = score > 0;
        let sc_favors_not_taken = score < 0;
        let opposite = (raw_taken && sc_favors_not_taken) || (!raw_taken && sc_favors_taken);
        let flipped = weak && opposite && abs_score >= SC_FLIP_THRESHOLD;
        let final_taken = if flipped { !raw_taken } else { raw_taken };
        ScSlotResult {
            valid: true,
            raw_taken,
            final_taken,
            sc_participated: true,
            flipped,
            low_margin,
            score,
            indices,
        }
    }

    /// Check bank separation between A and B windows in paired mode (bit 5 disjoint).
    pub fn paired_banks_disjoint(a_window_base: u64, b_window_base: u64) -> bool {
        ((a_window_base ^ b_window_base) & 0x20) != 0
    }

    pub fn empty_sc_slot() -> ScSlotResult {
        SC_SLOT_RESULT_EMPTY
    }
}

#[cl_component]
pub struct TageV2CL<
    const TABLE_SIZE: usize = TAGE_TAGGED_TABLES,
    const BANKS: usize = TAGE_BANKS,
    const BUF_DEPTH: usize = TAGE_TRAIN_BUF_DEPTH,
    const SC_ENABLE: bool = false,
> {
    // 8 tagged tables + 1 base table.
    #[state(default = [[TAGE_ENTRY_INVALID; TABLE_SIZE]; TAGE_NUM_TABLES])]
    pub entries: [[TageEntry; TABLE_SIZE]; TAGE_NUM_TABLES],
    #[state(default = [0; TABLE_SIZE])]
    pub base: [u8; TABLE_SIZE],

    // Per-(array, bank) FIFO write buffers (array 0..7 tagged, array 8 base).
    #[state(default = [[[TAGE_BUF_EMPTY; BUF_DEPTH]; BANKS]; TAGE_NUM_ARRAYS])]
    pub buffers: [[[TageBufSlot; BUF_DEPTH]; BANKS]; TAGE_NUM_ARRAYS],

    // Optional Statistical Corrector (SC) tables & write buffers (active when SC_ENABLE == true).
    #[state(default = [[0; SC_TABLE_SIZE]; SC_NUM_TABLES])]
    pub sc_tables: [[i8; SC_TABLE_SIZE]; SC_NUM_TABLES],
    #[state(default = [[[SC_BUF_EMPTY; SC_TRAIN_BUF_DEPTH]; SC_BANKS]; SC_NUM_TABLES])]
    pub sc_buffers: [[[ScBufSlot; SC_TRAIN_BUF_DEPTH]; SC_BANKS]; SC_NUM_TABLES],

    // 4-stage (TAGE) or 5-stage (TAGE-SC) pipeline registers.
    #[state(default = TAGE_STAGE1_EMPTY)]
    stage1_req: TageStage1Req,
    #[state(default = false)]
    stage1_valid: bool,
    #[state(default = TAGE_STAGE2_EMPTY)]
    stage2_reads: TageStage2Reads,
    #[state(default = false)]
    stage2_valid: bool,
    #[state(default = TAGE_WINDOW_RESULT_EMPTY)]
    stage3_result: TageWindowResult,
    #[state(default = [0; FT_SIZE_SLOTS])]
    stage3_keys: [u64; FT_SIZE_SLOTS],
    #[state(default = 0)]
    stage3_ghr: u64,
    #[state(default = false)]
    stage3_valid: bool,
    #[state(default = TAGE_WINDOW_RESULT_EMPTY)]
    stage4_result: TageWindowResult,
    #[state(default = false)]
    stage4_valid: bool,
    // Paired lane-B lockstep pipeline registers (active only when b_valid is true).
    #[state(default = TAGE_STAGE1_EMPTY)]
    stage1_req_b: TageStage1Req,
    #[state(default = false)]
    stage1_b_valid: bool,
    #[state(default = TAGE_STAGE2_EMPTY)]
    stage2_reads_b: TageStage2Reads,
    #[state(default = false)]
    stage2_b_valid: bool,
    #[state(default = TAGE_WINDOW_RESULT_EMPTY)]
    stage3_result_b: TageWindowResult,
    #[state(default = [0; FT_SIZE_SLOTS])]
    stage3_keys_b: [u64; FT_SIZE_SLOTS],
    #[state(default = 0)]
    stage3_ghr_b: u64,
    #[state(default = false)]
    stage3_b_valid: bool,
    #[state(default = TAGE_WINDOW_RESULT_EMPTY)]
    stage4_result_b: TageWindowResult,
    #[state(default = false)]
    stage4_b_valid: bool,
    #[state(default = 0)]
    accept_seq: u64,

    // Path registers (TAGE-6c.2a): 400-bit raw path `P`.
    #[state(default = Bits::<400>::ZERO)]
    pub state_path_front: Bits<400>,
    #[state(default = Bits::<400>::ZERO)]
    pub state_path_lookahead: Bits<400>,

    #[state(default = TAGE_TRAIN_RESULT_EMPTY)]
    pub last_train_result: TageTrainResult,

    // Pending command/request slots.
    #[pending]
    pending_window: Pending<TageWindowReq>,
    #[pending(vis = bypass)]
    pending_result_consumed: Pending<()>,
    #[pending]
    pending_flush: Pending<()>,
    #[pending]
    pending_train_writes: Pending<[TagePendingWrite; TAGE_MAX_WRITES]>,
    #[pending]
    pending_sc_train: Pending<ScTrainReq>,
    #[pending]
    pending_finalize: PendingBatch<TageFinalizePathReq, 2>,
    #[pending]
    pending_retry_path: Pending<()>,
    #[pending]
    pending_squash_path: Pending<TageSquashPathReq>,
}

impl<const TABLE_SIZE: usize, const BANKS: usize, const BUF_DEPTH: usize, const SC_ENABLE: bool>
    TageV2CL<TABLE_SIZE, BANKS, BUF_DEPTH, SC_ENABLE>
{
    pub fn construct() -> Self {
        assert!(TABLE_SIZE > 0 && TABLE_SIZE <= TAGE_TAGGED_TABLES);
        assert!(BANKS > 0 && BANKS.is_power_of_two());
        assert!(BUF_DEPTH > 0);
        Self::cl_new()
    }
}

#[cl_impl]
impl<const TABLE_SIZE: usize, const BANKS: usize, const BUF_DEPTH: usize, const SC_ENABLE: bool>
    TageV2CL<TABLE_SIZE, BANKS, BUF_DEPTH, SC_ENABLE>
{
    fn read_tagged_merged(&self, table: usize, index: usize) -> TageEntry {
        let bank = index & (BANKS - 1);
        let mut out = self.entries[table][index];
        let mut j = 0;
        while j < BUF_DEPTH {
            let slot = self.buffers[table][bank][j];
            if slot.valid && slot.index == index {
                out = slot.entry;
            }
            j += 1;
        }
        out
    }

    fn read_sc_merged(&self, table: usize, index: usize) -> i8 {
        let bank = index & (SC_BANKS - 1);
        let mut out = self.sc_tables[table][index];
        let mut j = 0;
        while j < SC_TRAIN_BUF_DEPTH {
            let sl = self.sc_buffers[table][bank][j];
            if sl.valid && sl.index == index {
                out = sl.val;
            }
            j += 1;
        }
        out
    }

    fn read_base_merged(&self, index: usize) -> u8 {
        let bank = index & (BANKS - 1);
        let mut out = self.base[index];
        let mut j = 0;
        while j < BUF_DEPTH {
            let slot = self.buffers[TAGE_BASE_ARRAY][bank][j];
            if slot.valid && slot.index == index {
                out = slot.base_val;
            }
            j += 1;
        }
        out
    }

    fn select_slot_live(&self, key: u64, h_i: [u16; TAGE_NUM_TABLES]) -> SlotPrediction {
        let mut indices = [0usize; TAGE_NUM_TABLES];
        let mut tags = [0u16; TAGE_NUM_TABLES];
        let mut entries = [TAGE_ENTRY_INVALID; TAGE_NUM_TABLES];
        let mut t = 0;
        while t < TAGE_NUM_TABLES {
            let idx = pure::tage_index(key, h_i[t]) % TABLE_SIZE;
            indices[t] = idx;
            tags[t] = pure::tage_tag(key, pure::rotl10(h_i[t], t));
            entries[t] = self.read_tagged_merged(t, idx);
            t += 1;
        }
        let bidx = pure::tage_base_index(key) % TABLE_SIZE;
        let bval = self.read_base_merged(bidx);
        pure::select_slot_reads(TageSlotReads {
            table_indices: indices,
            table_tags: tags,
            table_entries: entries,
            base_index: bidx,
            base_counter: bval,
        })
    }

    fn can_enqueue_writes(&self, writes: &[TagePendingWrite; TAGE_MAX_WRITES]) -> bool {
        let mut wi = 0;
        while wi < TAGE_MAX_WRITES {
            let w = writes[wi];
            if w.valid {
                let bank = w.index & (BANKS - 1);
                let mut buf_count = 0usize;
                let mut j = 0;
                while j < BUF_DEPTH {
                    if self.buffers[w.array][bank][j].valid {
                        buf_count += 1;
                    }
                    j += 1;
                }
                let mut added = 0usize;
                let mut wj = 0;
                while wj < TAGE_MAX_WRITES {
                    let ow = writes[wj];
                    if ow.valid && ow.array == w.array && (ow.index & (BANKS - 1)) == bank {
                        let mut in_buf = false;
                        let mut bj = 0;
                        while bj < BUF_DEPTH {
                            let sl = self.buffers[w.array][bank][bj];
                            if sl.valid && sl.index == ow.index {
                                in_buf = true;
                                break;
                            }
                            bj += 1;
                        }
                        let mut seen_earlier = false;
                        let mut wk = 0;
                        while wk < wj {
                            let pw = writes[wk];
                            if pw.valid
                                && pw.array == w.array
                                && (pw.index & (BANKS - 1)) == bank
                                && pw.index == ow.index
                            {
                                seen_earlier = true;
                                break;
                            }
                            wk += 1;
                        }
                        if !in_buf && !seen_earlier {
                            added += 1;
                        }
                    }
                    wj += 1;
                }
                if buf_count + added > BUF_DEPTH {
                    return false;
                }
            }
            wi += 1;
        }
        true
    }

    fn plan_train_writes(
        &self,
        req: TageTrainReq,
    ) -> ([TagePendingWrite; TAGE_MAX_WRITES], usize, usize) {
        let (provider, alternate, base_idx) = if req.use_snapshot {
            (req.provider, req.alternate, req.base_index % TABLE_SIZE)
        } else {
            let sel = self.select_slot_live(req.key, req.h_i);
            (sel.provider, sel.alternate, sel.base_index as usize)
        };

        let base_counter = self.read_base_merged(base_idx);
        let correct = req.predicted_taken == req.taken;
        let mut writes = [TAGE_PENDING_WRITE_EMPTY; TAGE_MAX_WRITES];
        let mut wlen = 0usize;

        if provider.tagged {
            let pt = provider.table as usize;
            let pidx = (provider.index as usize) % TABLE_SIZE;
            let p_entry = self.read_tagged_merged(pt, pidx);
            let new_p_counter = if req.d6_sat && correct {
                p_entry.counter
            } else {
                pure::counter_step(p_entry.counter, req.taken)
            };
            let a_counter = if alternate.tagged {
                self.read_tagged_merged(
                    alternate.table as usize,
                    (alternate.index as usize) % TABLE_SIZE,
                )
                .counter
            } else {
                base_counter
            };
            let a_correct = (a_counter >= 2) == req.taken;
            let new_useful = if correct != a_correct {
                pure::useful_step(p_entry.useful, correct)
            } else {
                p_entry.useful
            };
            if new_p_counter != p_entry.counter || new_useful != p_entry.useful {
                writes[wlen] = TagePendingWrite {
                    valid: true,
                    array: pt,
                    index: pidx,
                    entry: TageEntry {
                        valid: true,
                        tag: p_entry.tag,
                        counter: new_p_counter,
                        useful: new_useful,
                    },
                    base_val: 0,
                };
                wlen += 1;
            }
        }

        let new_base = pure::counter_step(base_counter, req.taken);
        if new_base != base_counter {
            writes[wlen] = TagePendingWrite {
                valid: true,
                array: TAGE_BASE_ARRAY,
                index: base_idx,
                entry: TAGE_ENTRY_INVALID,
                base_val: new_base,
            };
            wlen += 1;
        }

        let mut uroom = 0usize;
        if !correct {
            let mut t = TAGE_NUM_TABLES;
            while t > 0 {
                t -= 1;
                if provider.tagged && (provider.table as usize) == t {
                    continue;
                }
                let idx = pure::tage_index(req.key, req.h_i[t]) % TABLE_SIZE;
                let cur = self.read_tagged_merged(t, idx);
                if cur.valid && cur.useful != 0 {
                    continue;
                }
                writes[wlen] = TagePendingWrite {
                    valid: true,
                    array: t,
                    index: idx,
                    entry: TageEntry {
                        valid: true,
                        tag: pure::tage_tag(req.key, pure::rotl10(req.h_i[t], t)),
                        counter: if req.taken { 2 } else { 1 },
                        useful: 0,
                    },
                    base_val: 0,
                };
                wlen += 1;
                uroom += 1;
                if uroom == 2 {
                    break;
                }
            }
        }

        (writes, uroom, wlen)
    }

    // ---- Ports (§1.6.2a) ----

    #[callee(rdy = !self.pending_window.valid() && (!self.stage1_valid || !self.stage2_valid || !self.stage3_valid || (SC_ENABLE && !self.stage4_valid) || self.pending_result_consumed.valid()))]
    pub fn window_at_req(&mut self, req: TageWindowReq) {
        self.pending_window.set(req);
    }

    #[callee(rdy = (if SC_ENABLE { self.stage4_valid } else { self.stage3_valid }) && !self.pending_result_consumed.valid(), vis = bypass)]
    pub fn window_result_req(&mut self) -> Option<TageWindowResult> {
        if SC_ENABLE {
            if !self.stage4_valid || self.pending_result_consumed.valid() {
                return None;
            }
            self.pending_result_consumed.set(());
            Some(self.stage4_result)
        } else {
            if !self.stage3_valid || self.pending_result_consumed.valid() {
                return None;
            }
            self.pending_result_consumed.set(());
            Some(self.stage3_result)
        }
    }

    /// Read-only peek of paired lane-B result in lockstep with `window_result_req`.
    #[callee]
    pub fn window_result_b_req(&self) -> Option<TageWindowResult> {
        if SC_ENABLE {
            if self.stage4_valid && self.stage4_b_valid {
                Some(self.stage4_result_b)
            } else {
                None
            }
        } else if self.stage3_valid && self.stage3_b_valid {
            Some(self.stage3_result_b)
        } else {
            None
        }
    }

    #[callee]
    pub fn flush_pipeline_req(&mut self) {
        self.pending_flush.set(());
    }

    #[callee(rdy = self.pending_finalize.len() < 2)]
    pub fn finalize_path_req(&mut self, req: TageFinalizePathReq) {
        self.pending_finalize.push(req);
    }

    #[callee(rdy = !self.pending_retry_path.valid())]
    pub fn retry_path_req(&mut self) {
        self.pending_retry_path.set(());
    }

    #[callee(rdy = !self.pending_squash_path.valid())]
    pub fn squash_path_req(&mut self, req: TageSquashPathReq) {
        self.pending_squash_path.set(req);
    }

    #[callee]
    pub fn checkpoint_image_req(&self) -> (Bits<400>, [u16; TAGE_NUM_TABLES]) {
        (self.state_path_front, pure::path_folds(self.state_path_front))
    }

    /// Atomic resolve enqueue (ADR-0050 D5): returns `accepted = false` without
    /// modifying any buffer or array when any target bank buffer lacks room.
    #[callee(rdy = !self.pending_train_writes.valid())]
    pub fn train_resolve_req(&mut self, req: TageTrainReq) -> TageTrainResult {
        let (writes, uroom, wlen) = self.plan_train_writes(req);
        if !self.can_enqueue_writes(&writes) {
            return TageTrainResult {
                accepted: false,
                uroom,
                write_count: wlen,
            };
        }
        self.pending_train_writes.set(writes);
        if SC_ENABLE && req.valid && req.sc_participated && (req.taken != req.predicted_taken || req.sc_low_margin) && !self.pending_sc_train.valid() {
            self.pending_sc_train.set(ScTrainReq {
                valid: true,
                key: req.key,
                ghr: req.sc_ghr,
                actual_taken: req.taken,
                final_pred_taken: req.predicted_taken,
                sc_participated: req.sc_participated,
                low_margin: req.sc_low_margin,
            });
        }
        TageTrainResult {
            accepted: true,
            uroom,
            write_count: wlen,
        }
    }

    #[callee]
    pub fn counter_at(&self, key: u64, h_i: [u16; TAGE_NUM_TABLES]) -> u8 {
        self.select_slot_live(key, h_i).value
    }

    #[callee]
    pub fn read_tagged(&self, table: usize, index: usize) -> TageEntry {
        self.read_tagged_merged(table, index)
    }

    #[callee]
    pub fn read_base(&self, index: usize) -> u8 {
        self.read_base_merged(index)
    }

    #[callee]
    pub fn buffered_count(&self, array: usize, bank: usize) -> usize {
        let mut n = 0usize;
        let mut j = 0;
        while j < BUF_DEPTH {
            if self.buffers[array][bank][j].valid {
                n += 1;
            }
            j += 1;
        }
        n
    }

    // ---- COMMIT: path finalize -> atomic enqueue -> drain -> 3-stage advance -> retry/squash ----

    #[commit]
    pub fn commit(&mut self) {
        for fin in self.pending_finalize.drain() {
            let n = if fin.count > FT_SIZE_SLOTS {
                FT_SIZE_SLOTS
            } else {
                fin.count
            };
            let mut p = self.state_path_front;
            let mut i = 0;
            while i < n {
                p = pure::path_push(p, fin.keys[i]);
                i += 1;
            }
            self.state_path_front = p;
        }

        if let Some(writes) = self.pending_train_writes.try_consume() {
            let ok = self.can_enqueue_writes(&writes);
            assert!(ok, "TageV2CL: atomic enqueue failed after can_enqueue");
            let mut wcount = 0usize;
            let mut wi = 0;
            while wi < TAGE_MAX_WRITES {
                let w = writes[wi];
                if w.valid {
                    wcount += 1;
                    let bank = w.index & (BANKS - 1);
                    let mut merged = false;
                    let mut j = 0;
                    while j < BUF_DEPTH {
                        if self.buffers[w.array][bank][j].valid
                            && self.buffers[w.array][bank][j].index == w.index
                        {
                            self.buffers[w.array][bank][j].entry = w.entry;
                            self.buffers[w.array][bank][j].base_val = w.base_val;
                            merged = true;
                            break;
                        }
                        j += 1;
                    }
                    if !merged {
                        let mut placed = false;
                        let mut j2 = 0;
                        while j2 < BUF_DEPTH {
                            if !self.buffers[w.array][bank][j2].valid {
                                self.buffers[w.array][bank][j2] = TageBufSlot {
                                    valid: true,
                                    index: w.index,
                                    entry: w.entry,
                                    base_val: w.base_val,
                                };
                                placed = true;
                                break;
                            }
                            j2 += 1;
                        }
                        assert!(placed, "TageV2CL: write buffer unexpectedly full");
                    }
                }
                wi += 1;
            }
            self.last_train_result = TageTrainResult {
                accepted: true,
                uroom: 0,
                write_count: wcount,
            };
        }

        // Optional SC train enqueue into per-(table, bank) buffers.
        if SC_ENABLE {
            if let Some(st) = self.pending_sc_train.try_consume() {
                if st.valid {
                    let mut ti = 0usize;
                    while ti < SC_NUM_TABLES {
                        let idx = pure::sc_index(st.key, st.ghr, ti);
                        let bank = idx & (SC_BANKS - 1);
                        let cur = self.read_sc_merged(ti, idx);
                        let nxt = pure::sc_step(cur, st.actual_taken);
                        let mut merged = false;
                        let mut j = 0usize;
                        while j < SC_TRAIN_BUF_DEPTH {
                            if self.sc_buffers[ti][bank][j].valid
                                && self.sc_buffers[ti][bank][j].index == idx
                            {
                                self.sc_buffers[ti][bank][j].val = nxt;
                                merged = true;
                                break;
                            }
                            j = j.wrapping_add(1);
                        }
                        if !merged {
                            let mut j2 = 0usize;
                            while j2 < SC_TRAIN_BUF_DEPTH {
                                if !self.sc_buffers[ti][bank][j2].valid {
                                    self.sc_buffers[ti][bank][j2] = ScBufSlot {
                                        valid: true,
                                        index: idx,
                                        val: nxt,
                                    };
                                    break;
                                }
                                j2 = j2.wrapping_add(1);
                            }
                        }
                        ti = ti.wrapping_add(1);
                    }
                }
            }
        }

        // 4-stage (TAGE) or 5-stage (TAGE-SC) pipeline view (flush presents an empty pipeline view).
        let flushed = self.pending_flush.try_consume().is_some();
        let consumed = self.pending_result_consumed.try_consume().is_some() && !flushed;
        let s1_v = self.stage1_valid && !flushed;
        let s2_v = self.stage2_valid && !flushed;
        let s3_v = self.stage3_valid && !flushed;
        let s4_v = SC_ENABLE && self.stage4_valid && !flushed;
        let s4_accept = SC_ENABLE && s3_v && (!s4_v || consumed);
        let s3_consumed = if SC_ENABLE { s4_accept } else { consumed };
        let s3_accept = s2_v && (!s3_v || s3_consumed);
        let s2_free_pre = !s2_v || s3_accept;
        let s2_reading = s1_v && s2_free_pre;

        // Drain 1 oldest buffered write per (array, bank) when stage-2 is not reading (1RW read-first).
        if !s2_reading {
            let mut a = 0;
            while a < TAGE_NUM_ARRAYS {
                let mut b = 0;
                while b < BANKS {
                    if self.buffers[a][b][0].valid {
                        let sl = self.buffers[a][b][0];
                        let mut j = 0;
                        while j + 1 < BUF_DEPTH {
                            self.buffers[a][b][j] = self.buffers[a][b][j + 1];
                            j += 1;
                        }
                        self.buffers[a][b][BUF_DEPTH - 1] = TAGE_BUF_EMPTY;
                        if a == TAGE_BASE_ARRAY {
                            self.base[sl.index] = sl.base_val;
                        } else {
                            self.entries[a][sl.index] = sl.entry;
                        }
                    }
                    b += 1;
                }
                a += 1;
            }
        }
        // S4 SC correction stage (active only when SC_ENABLE == true).
        if SC_ENABLE {
            if !s4_accept {
                let mut ti = 0usize;
                while ti < SC_NUM_TABLES {
                    let mut b = 0usize;
                    while b < SC_BANKS {
                        if self.sc_buffers[ti][b][0].valid {
                            let sl = self.sc_buffers[ti][b][0];
                            let mut j = 0usize;
                            while j + 1 < SC_TRAIN_BUF_DEPTH {
                                self.sc_buffers[ti][b][j] = self.sc_buffers[ti][b][j + 1];
                                j = j.wrapping_add(1);
                            }
                            self.sc_buffers[ti][b][SC_TRAIN_BUF_DEPTH - 1] = SC_BUF_EMPTY;
                            self.sc_tables[ti][sl.index] = sl.val;
                        }
                        b = b.wrapping_add(1);
                    }
                    ti = ti.wrapping_add(1);
                }
            }
            if s4_accept {
                let mut res = self.stage3_result;
                let mut i = 0usize;
                while i < res.count && i < FT_SIZE_SLOTS {
                    let key = self.stage3_keys[i];
                    let ghr = self.stage3_ghr;
                    let i0 = pure::sc_index(key, ghr, 0);
                    let i1 = pure::sc_index(key, ghr, 1);
                    let i2 = pure::sc_index(key, ghr, 2);
                    let c0 = self.read_sc_merged(0, i0);
                    let c1 = self.read_sc_merged(1, i1);
                    let c2 = self.read_sc_merged(2, i2);
                    let scr = pure::eval_sc_slot(res.slots[i].value, c0, c1, c2, [i0 as u16, i1 as u16, i2 as u16]);
                    res.slots[i].sc_participated = scr.sc_participated;
                    res.slots[i].sc_low_margin = scr.low_margin;
                    if scr.flipped {
                        res.slots[i].value = if scr.final_taken { 2 } else { 1 };
                        res.slots[i].sat = false;
                    }
                    i = i.wrapping_add(1);
                }
                self.stage4_result = res;
                self.stage4_valid = true;
                if self.stage3_b_valid {
                    let mut res_b = self.stage3_result_b;
                    let mut ib = 0usize;
                    while ib < res_b.count && ib < FT_SIZE_SLOTS {
                        let key = self.stage3_keys_b[ib];
                        let ghr = self.stage3_ghr_b;
                        let i0 = pure::sc_index(key, ghr, 0);
                        let i1 = pure::sc_index(key, ghr, 1);
                        let i2 = pure::sc_index(key, ghr, 2);
                        let c0 = self.read_sc_merged(0, i0);
                        let c1 = self.read_sc_merged(1, i1);
                        let c2 = self.read_sc_merged(2, i2);
                        let scr = pure::eval_sc_slot(res_b.slots[ib].value, c0, c1, c2, [i0 as u16, i1 as u16, i2 as u16]);
                        res_b.slots[ib].sc_participated = scr.sc_participated;
                        res_b.slots[ib].sc_low_margin = scr.low_margin;
                        if scr.flipped {
                            res_b.slots[ib].value = if scr.final_taken { 2 } else { 1 };
                            res_b.slots[ib].sat = false;
                        }
                        ib = ib.wrapping_add(1);
                    }
                    self.stage4_result_b = res_b;
                    self.stage4_b_valid = true;
                } else {
                    self.stage4_result_b = TAGE_WINDOW_RESULT_EMPTY;
                    self.stage4_b_valid = false;
                }
            } else if s4_v && !consumed {
                // hold stage4
            } else {
                self.stage4_result = TAGE_WINDOW_RESULT_EMPTY;
                self.stage4_valid = false;
                self.stage4_result_b = TAGE_WINDOW_RESULT_EMPTY;
                self.stage4_b_valid = false;
            }
        }

        if s3_accept {
            let mut slots = [SLOT_PRED_EMPTY; FT_SIZE_SLOTS];
            let mut i = 0;
            while i < self.stage2_reads.count {
                slots[i] = pure::select_slot_reads(self.stage2_reads.slots[i]);
                i += 1;
            }
            self.stage3_result = TageWindowResult {
                in_flight_id: self.stage2_reads.id,
                count: self.stage2_reads.count,
                slots,
                h_i: self.stage2_reads.h_i,
            };
            self.stage3_keys = self.stage2_reads.keys;
            self.stage3_ghr = self.stage2_reads.ghr;
            self.stage3_valid = true;
            if self.stage2_b_valid {
                let mut slots_b = [SLOT_PRED_EMPTY; FT_SIZE_SLOTS];
                let mut ib = 0usize;
                while ib < self.stage2_reads_b.count {
                    slots_b[ib] = pure::select_slot_reads(self.stage2_reads_b.slots[ib]);
                    ib += 1;
                }
                self.stage3_result_b = TageWindowResult {
                    in_flight_id: self.stage2_reads_b.id,
                    count: self.stage2_reads_b.count,
                    slots: slots_b,
                    h_i: self.stage2_reads_b.h_i,
                };
                self.stage3_keys_b = self.stage2_reads_b.keys;
                self.stage3_ghr_b = self.stage2_reads_b.ghr;
                self.stage3_b_valid = true;
            } else {
                self.stage3_result_b = TAGE_WINDOW_RESULT_EMPTY;
                self.stage3_keys_b = [0; FT_SIZE_SLOTS];
                self.stage3_ghr_b = 0;
                self.stage3_b_valid = false;
            }
        } else if s3_v && !s3_consumed {
            // hold stage3
        } else {
            self.stage3_result = TAGE_WINDOW_RESULT_EMPTY;
            self.stage3_keys = [0; FT_SIZE_SLOTS];
            self.stage3_ghr = 0;
            self.stage3_valid = false;
            self.stage3_result_b = TAGE_WINDOW_RESULT_EMPTY;
            self.stage3_keys_b = [0; FT_SIZE_SLOTS];
            self.stage3_ghr_b = 0;
            self.stage3_b_valid = false;
        }

        let s2_free = !s2_v || s3_accept;
        if s1_v && s2_free {
            let mut reads = [TAGE_SLOT_READS_EMPTY; FT_SIZE_SLOTS];
            let mut s = 0;
            while s < self.stage1_req.count {
                let mut entries = [TAGE_ENTRY_INVALID; TAGE_NUM_TABLES];
                let mut t = 0;
                while t < TAGE_NUM_TABLES {
                    entries[t] = self.read_tagged_merged(t, self.stage1_req.indices[s][t]);
                    t += 1;
                }
                let bidx = self.stage1_req.base_indices[s];
                reads[s] = TageSlotReads {
                    table_indices: self.stage1_req.indices[s],
                    table_tags: self.stage1_req.tags[s],
                    table_entries: entries,
                    base_index: bidx,
                    base_counter: self.read_base_merged(bidx),
                };
                s += 1;
            }
            self.stage2_reads = TageStage2Reads {
                count: self.stage1_req.count,
                keys: self.stage1_req.keys,
                ghr: self.stage1_req.ghr,
                slots: reads,
                h_i: self.stage1_req.h_i,
                id: self.stage1_req.id,
            };
            self.stage2_valid = true;
            if self.stage1_b_valid {
                let mut reads_b = [TAGE_SLOT_READS_EMPTY; FT_SIZE_SLOTS];
                let mut sb = 0usize;
                while sb < self.stage1_req_b.count {
                    let mut entries_b = [TAGE_ENTRY_INVALID; TAGE_NUM_TABLES];
                    let mut tb = 0usize;
                    while tb < TAGE_NUM_TABLES {
                        entries_b[tb] = self.read_tagged_merged(tb, self.stage1_req_b.indices[sb][tb]);
                        tb += 1;
                    }
                    let bidx_b = self.stage1_req_b.base_indices[sb];
                    reads_b[sb] = TageSlotReads {
                        table_indices: self.stage1_req_b.indices[sb],
                        table_tags: self.stage1_req_b.tags[sb],
                        table_entries: entries_b,
                        base_index: bidx_b,
                        base_counter: self.read_base_merged(bidx_b),
                    };
                    sb += 1;
                }
                self.stage2_reads_b = TageStage2Reads {
                    count: self.stage1_req_b.count,
                    keys: self.stage1_req_b.keys,
                    ghr: self.stage1_req_b.ghr,
                    slots: reads_b,
                    h_i: self.stage1_req_b.h_i,
                    id: self.stage1_req_b.id,
                };
                self.stage2_b_valid = true;
            } else {
                self.stage2_reads_b = TAGE_STAGE2_EMPTY;
                self.stage2_b_valid = false;
            }
        } else if s2_v && !s3_accept {
            // hold stage2
        } else {
            self.stage2_reads = TAGE_STAGE2_EMPTY;
            self.stage2_valid = false;
            self.stage2_reads_b = TAGE_STAGE2_EMPTY;
            self.stage2_b_valid = false;
        }

        let s1_free = !s1_v || s2_free;
        if s1_free {
            if let Some(wreq) = self.pending_window.try_consume() {
                let h_i = if wreq.path_mode {
                    pure::path_folds(self.state_path_lookahead)
                } else {
                    wreq.h_i
                };
                let count = if wreq.count > FT_SIZE_SLOTS {
                    FT_SIZE_SLOTS
                } else {
                    wreq.count
                };
                let mut indices = [[0usize; TAGE_NUM_TABLES]; FT_SIZE_SLOTS];
                let mut tags = [[0u16; TAGE_NUM_TABLES]; FT_SIZE_SLOTS];
                let mut base_indices = [0usize; FT_SIZE_SLOTS];
                let mut s = 0;
                while s < count {
                    let key = wreq.keys[s];
                    let mut t = 0;
                    while t < TAGE_NUM_TABLES {
                        let h = h_i[t];
                        indices[s][t] = pure::tage_index(key, h) % TABLE_SIZE;
                        tags[s][t] = pure::tage_tag(key, pure::rotl10(h, t));
                        t += 1;
                    }
                    base_indices[s] = pure::tage_base_index(key) % TABLE_SIZE;
                    s += 1;
                }
                self.stage1_req = TageStage1Req {
                    count,
                    keys: wreq.keys,
                    ghr: wreq.ghr,
                    indices,
                    tags,
                    base_indices,
                    h_i,
                    id: self.accept_seq,
                };
                self.stage1_valid = true;
                self.accept_seq += 1;

                if wreq.path_mode {
                    let bcnt = if wreq.branch_count > FT_SIZE_SLOTS {
                        FT_SIZE_SLOTS
                    } else {
                        wreq.branch_count
                    };
                    let mut p = self.state_path_lookahead;
                    let mut j = 0;
                    while j < bcnt {
                        p = pure::path_push(p, wreq.branch_keys[j]);
                        j += 1;
                    }
                    self.state_path_lookahead = p;
                }
                if wreq.b_valid {
                    let h_i_b = if wreq.path_mode {
                        pure::path_folds(self.state_path_lookahead)
                    } else {
                        wreq.h_i
                    };
                    let count_b = if wreq.b_count > FT_SIZE_SLOTS {
                        FT_SIZE_SLOTS
                    } else {
                        wreq.b_count
                    };
                    let mut indices_b = [[0usize; TAGE_NUM_TABLES]; FT_SIZE_SLOTS];
                    let mut tags_b = [[0u16; TAGE_NUM_TABLES]; FT_SIZE_SLOTS];
                    let mut base_indices_b = [0usize; FT_SIZE_SLOTS];
                    let mut sb = 0usize;
                    while sb < count_b {
                        let key = wreq.b_keys[sb];
                        let mut tb = 0usize;
                        while tb < TAGE_NUM_TABLES {
                            let h = h_i_b[tb];
                            indices_b[sb][tb] = pure::tage_index(key, h) % TABLE_SIZE;
                            tags_b[sb][tb] = pure::tage_tag(key, pure::rotl10(h, tb));
                            tb += 1;
                        }
                        base_indices_b[sb] = pure::tage_base_index(key) % TABLE_SIZE;
                        sb += 1;
                    }
                    self.stage1_req_b = TageStage1Req {
                        count: count_b,
                        keys: wreq.b_keys,
                        ghr: wreq.b_ghr,
                        indices: indices_b,
                        tags: tags_b,
                        base_indices: base_indices_b,
                        h_i: h_i_b,
                        id: self.accept_seq,
                    };
                    self.stage1_b_valid = true;
                    if wreq.path_mode {
                        let bcnt_b = if wreq.b_branch_count > FT_SIZE_SLOTS {
                            FT_SIZE_SLOTS
                        } else {
                            wreq.b_branch_count
                        };
                        let mut p = self.state_path_lookahead;
                        let mut j = 0usize;
                        while j < bcnt_b {
                            p = pure::path_push(p, wreq.b_branch_keys[j]);
                            j += 1;
                        }
                        self.state_path_lookahead = p;
                    }
                } else {
                    self.stage1_req_b = TAGE_STAGE1_EMPTY;
                    self.stage1_b_valid = false;
                }
            } else {
                self.stage1_req = TAGE_STAGE1_EMPTY;
                self.stage1_valid = false;
                self.stage1_req_b = TAGE_STAGE1_EMPTY;
                self.stage1_b_valid = false;
            }
        }

        // Retry/squash are the last writers of path registers.
        if self.pending_retry_path.try_consume().is_some() {
            self.state_path_lookahead = self.state_path_front;
        }
        if let Some(sq) = self.pending_squash_path.try_consume() {
            let p = pure::corrective_path(
                sq.ckpt,
                sq.leading_keys,
                sq.leading_count,
                sq.z_key,
            );
            self.state_path_front = p;
            self.state_path_lookahead = p;
        }
    }
}

// ---- Phase 1D: Statistical Corrector (SC) & 5-stage Paired TAGE-SC (TAGEv2 §§4.4, 4.6) ----

pub const SC_NUM_TABLES: usize = 3;
pub const SC_TABLE_SIZE: usize = 1024;
pub const SC_BANKS: usize = 32;
pub const SC_HIST_LENGTHS: [usize; SC_NUM_TABLES] = [0, 8, 20];
pub const SC_MIN_VAL: i8 = -32;
pub const SC_MAX_VAL: i8 = 31;
pub const SC_FLIP_THRESHOLD: i16 = 12;
pub const SC_TRAIN_BUF_DEPTH: usize = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ScSlotResult {
    pub valid: bool,
    pub raw_taken: bool,
    pub final_taken: bool,
    pub sc_participated: bool,
    pub flipped: bool,
    pub low_margin: bool,
    pub score: i16,
    pub indices: [u16; SC_NUM_TABLES],
}

pub const SC_SLOT_RESULT_EMPTY: ScSlotResult = ScSlotResult {
    valid: false,
    raw_taken: false,
    final_taken: false,
    sc_participated: false,
    flipped: false,
    low_margin: false,
    score: 0,
    indices: [0; SC_NUM_TABLES],
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ScBufSlot {
    pub valid: bool,
    pub index: usize,
    pub val: i8,
}

pub const SC_BUF_EMPTY: ScBufSlot = ScBufSlot {
    valid: false,
    index: 0,
    val: 0,
};

/// Paired TAGE-SC lookup request: all 16 absolute A slots + optional sparse B conditional slot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PairedTageScReq {
    pub valid: bool,
    pub token_a: crate::cl::types::FtToken,
    pub a_window_base: u64,
    pub a_slot_valid_mask: u16,
    pub a_ghr: u64,
    pub a_h_i: [u16; TAGE_NUM_TABLES],
    pub b_present: bool,
    pub token_b: crate::cl::types::FtToken,
    pub b_window_base: u64,
    pub b_cond_valid: bool,
    pub b_cond_slot: u8,
    pub b_ghr: u64,
    pub b_h_i: [u16; TAGE_NUM_TABLES],
}

/// S3 raw TAGE result + S4 SC corrected result for a paired group.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PairedTageScResp {
    pub valid: bool,
    pub token_a: crate::cl::types::FtToken,
    pub a_evidence_mask: u16,
    pub a_raw_taken_mask: u16,
    pub a_final_taken_mask: u16,
    pub a_sc_part_mask: u16,
    pub a_low_margin_mask: u16,
    pub a_sc_flipped_mask: u16,
    pub a_providers: [SlotPrediction; FT_SIZE_SLOTS],
    pub b_present: bool,
    pub token_b: crate::cl::types::FtToken,
    pub b_bank_conflict: bool,
    pub b_evidence_valid: bool,
    pub b_cond_slot: u8,
    pub b_raw_taken: bool,
    pub b_final_taken: bool,
    pub b_sc_participated: bool,
    pub b_low_margin: bool,
    pub b_sc_flipped: bool,
    pub b_provider: SlotPrediction,
}

pub const PAIRED_TAGE_SC_RESP_EMPTY: PairedTageScResp = PairedTageScResp {
    valid: false,
    token_a: crate::cl::types::FT_TOKEN_EMPTY,
    a_evidence_mask: 0,
    a_raw_taken_mask: 0,
    a_final_taken_mask: 0,
    a_sc_part_mask: 0,
    a_low_margin_mask: 0,
    a_sc_flipped_mask: 0,
    a_providers: [SLOT_PRED_EMPTY; FT_SIZE_SLOTS],
    b_present: false,
    token_b: crate::cl::types::FT_TOKEN_EMPTY,
    b_bank_conflict: false,
    b_evidence_valid: false,
    b_cond_slot: 0,
    b_raw_taken: false,
    b_final_taken: false,
    b_sc_participated: false,
    b_low_margin: false,
    b_sc_flipped: false,
    b_provider: SLOT_PRED_EMPTY,
};

/// Resolve training event for SC (runs alongside TAGE training; no saturation filter on SC).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ScTrainReq {
    pub valid: bool,
    pub key: u64,
    pub ghr: u64,
    pub actual_taken: bool,
    pub final_pred_taken: bool,
    pub sc_participated: bool,
    pub low_margin: bool,
}


/// Phase 1D Statistical Corrector + 5-stage paired pipeline controller (`TageScUnitCL`).
/// Implements the 3 × 1024 signed 6-bit SC arrays with per-bank 4-entry FIFO write
/// buffers, write-to-read bypass, S3 raw -> S4 SC selection (including S3 override
/// reversal at S4 without reviving cancelled tokens), and atomic SC training enqueue.
#[cl_component]
pub struct TageScUnitCL<const BUF_DEPTH: usize = SC_TRAIN_BUF_DEPTH> {
    #[state(default = [[0; SC_TABLE_SIZE]; SC_NUM_TABLES])]
    pub sc_tables: [[i8; SC_TABLE_SIZE]; SC_NUM_TABLES],
    #[state(default = [[[SC_BUF_EMPTY; BUF_DEPTH]; SC_BANKS]; SC_NUM_TABLES])]
    pub sc_buffers: [[[ScBufSlot; BUF_DEPTH]; SC_BANKS]; SC_NUM_TABLES],

    // 5-stage pipeline staging: S2_read -> S3_raw -> S4_sc (ready for S5 finalize).
    #[state(default = PAIRED_TAGE_SC_RESP_EMPTY)]
    pub stage3_raw: PairedTageScResp,
    #[state(default = PAIRED_TAGE_SC_RESP_EMPTY)]
    pub stage4_sc: PairedTageScResp,
    /// Tracks whether lane B was already cancelled at S3 so S4 reversal never revives it.
    #[state(default = false)]
    pub stage3_b_cancelled: bool,
    #[state(default = false)]
    pub stage4_b_cancelled: bool,

    #[pending(vis = bypass)]
    pending_s2_in: Pending<(PairedTageScReq, [SlotPrediction; FT_SIZE_SLOTS], SlotPrediction)>,
    #[pending(vis = bypass)]
    pending_cancel_b_s3: Pending<bool>,
    #[pending(vis = bypass)]
    pending_flush: Pending<bool>,
    #[pending(vis = bypass)]
    pending_sc_train: Pending<ScTrainReq>,
}

impl<const BUF_DEPTH: usize> TageScUnitCL<BUF_DEPTH> {
    pub fn construct() -> Self {
        assert!(BUF_DEPTH >= 1);
        Self::cl_new()
    }
}

#[cl_impl]
impl<const BUF_DEPTH: usize> TageScUnitCL<BUF_DEPTH> {
    fn read_sc_merged(&self, table: usize, index: usize) -> i8 {
        let bank = index & (SC_BANKS - 1);
        let mut out = self.sc_tables[table][index];
        let mut j = 0usize;
        while j < BUF_DEPTH {
            let sl = self.sc_buffers[table][bank][j];
            if sl.valid && sl.index == index {
                out = sl.val;
            }
            j = j.wrapping_add(1);
        }
        out
    }

    fn can_enqueue_sc(&self, indices: [usize; SC_NUM_TABLES]) -> bool {
        let mut t = 0usize;
        while t < SC_NUM_TABLES {
            let idx = indices[t];
            let bank = idx & (SC_BANKS - 1);
            let mut cnt = 0usize;
            let mut present = false;
            let mut j = 0usize;
            while j < BUF_DEPTH {
                let sl = self.sc_buffers[t][bank][j];
                if sl.valid {
                    cnt = cnt.wrapping_add(1);
                    if sl.index == idx {
                        present = true;
                    }
                }
                j = j.wrapping_add(1);
            }
            if !present && cnt >= BUF_DEPTH {
                return false;
            }
            t = t.wrapping_add(1);
        }
        true
    }

    #[callee]
    pub fn read_sc_counter(&self, table: usize, index: usize) -> i8 {
        self.read_sc_merged(table % SC_NUM_TABLES, index % SC_TABLE_SIZE)
    }

    #[callee]
    pub fn s3_output(&self) -> PairedTageScResp {
        self.stage3_raw
    }

    #[callee]
    pub fn s4_output(&self) -> PairedTageScResp {
        self.stage4_sc
    }

    /// Feed S2 TAGE provider selections + paired request to produce S3 raw and S4 SC results.
    #[callee(vis = bypass)]
    pub fn submit_s2(
        &mut self,
        req: PairedTageScReq,
        a_providers: [SlotPrediction; FT_SIZE_SLOTS],
        b_provider: SlotPrediction,
    ) {
        self.pending_s2_in.set((req, a_providers, b_provider));
    }

    /// Signal that lane B of the current S3 group was cancelled (S4 SC reversal must NOT revive it).
    #[callee(vis = bypass)]
    pub fn cancel_s3_lane_b(&mut self) {
        self.pending_cancel_b_s3.set(true);
    }

    #[callee(vis = bypass)]
    pub fn flush(&mut self) {
        self.pending_flush.set(true);
    }

    /// Atomic SC resolve training (no saturation filter on SC; trains on wrong final OR low margin).
    #[callee(vis = bypass)]
    pub fn train_sc(&mut self, req: ScTrainReq) -> bool {
        if !req.valid || !req.sc_participated {
            return true;
        }
        let wrong_final = req.final_pred_taken != req.actual_taken;
        if !wrong_final && !req.low_margin {
            return true;
        }
        let indices = [
            pure::sc_index(req.key, req.ghr, 0),
            pure::sc_index(req.key, req.ghr, 1),
            pure::sc_index(req.key, req.ghr, 2),
        ];
        if !self.can_enqueue_sc(indices) {
            return false;
        }
        self.pending_sc_train.set(req);
        true
    }

    #[commit]
    pub fn apply(&mut self) {
        let flushed = self.pending_flush.try_consume().unwrap_or(false);
        let cancel_b_s3 = self.pending_cancel_b_s3.try_consume().unwrap_or(false);

        // 1. Enqueue atomic SC training writes if accepted.
        if let Some(tr) = self.pending_sc_train.try_consume() {
            let mut t = 0usize;
            while t < SC_NUM_TABLES {
                let idx = pure::sc_index(tr.key, tr.ghr, t);
                let cur = self.read_sc_merged(t, idx);
                let next_val = pure::sc_step(cur, tr.actual_taken);
                let bank = idx & (SC_BANKS - 1);
                let mut merged = false;
                let mut j = 0usize;
                while j < BUF_DEPTH {
                    if self.sc_buffers[t][bank][j].valid && self.sc_buffers[t][bank][j].index == idx
                    {
                        self.sc_buffers[t][bank][j].val = next_val;
                        merged = true;
                        break;
                    }
                    j = j.wrapping_add(1);
                }
                if !merged {
                    let mut j2 = 0usize;
                    while j2 < BUF_DEPTH {
                        if !self.sc_buffers[t][bank][j2].valid {
                            self.sc_buffers[t][bank][j2] = ScBufSlot {
                                valid: true,
                                index: idx,
                                val: next_val,
                            };
                            break;
                        }
                        j2 = j2.wrapping_add(1);
                    }
                }
                t = t.wrapping_add(1);
            }
        }

        // 2. Drain 1 oldest buffered SC write per (table, bank) when S2 is not reading.
        let s2_in = self.pending_s2_in.try_consume();
        if s2_in.is_none() {
            let mut t = 0usize;
            while t < SC_NUM_TABLES {
                let mut b = 0usize;
                while b < SC_BANKS {
                    if self.sc_buffers[t][b][0].valid {
                        let sl = self.sc_buffers[t][b][0];
                        let mut j = 0usize;
                        while j + 1 < BUF_DEPTH {
                            self.sc_buffers[t][b][j] = self.sc_buffers[t][b][j + 1];
                            j = j.wrapping_add(1);
                        }
                        self.sc_buffers[t][b][BUF_DEPTH - 1] = SC_BUF_EMPTY;
                        self.sc_tables[t][sl.index] = sl.val;
                    }
                    b = b.wrapping_add(1);
                }
                t = t.wrapping_add(1);
            }
        }

        // 3. Advance S3 -> S4 (never revive a lane B cancelled at S3).
        if flushed {
            self.stage3_raw = PAIRED_TAGE_SC_RESP_EMPTY;
            self.stage4_sc = PAIRED_TAGE_SC_RESP_EMPTY;
            self.stage3_b_cancelled = false;
            self.stage4_b_cancelled = false;
            return;
        }

        let mut next_s4 = self.stage3_raw;
        let b_dead = self.stage3_b_cancelled || cancel_b_s3;
        if b_dead {
            next_s4.b_present = false;
            next_s4.b_evidence_valid = false;
            next_s4.token_b = crate::cl::types::FT_TOKEN_EMPTY;
        }
        self.stage4_sc = next_s4;
        self.stage4_b_cancelled = b_dead;

        // 4. Advance S2 -> S3: compute all 16 absolute A slots + sparse B conditional slot.
        if let Some((req, a_provs, b_prov)) = s2_in {
            if req.valid {
                let mut resp = PAIRED_TAGE_SC_RESP_EMPTY;
                resp.valid = true;
                resp.token_a = req.token_a;
                resp.a_evidence_mask = req.a_slot_valid_mask;
                resp.a_providers = a_provs;

                let mut s = 0usize;
                while s < FT_SIZE_SLOTS {
                    let bit = 1u16.wrapping_shl(s as u32);
                    if (req.a_slot_valid_mask & bit) != 0 {
                        let key = req.a_window_base.wrapping_add((s as u64).wrapping_mul(2));
                        let i0 = pure::sc_index(key, req.a_ghr, 0);
                        let i1 = pure::sc_index(key, req.a_ghr, 1);
                        let i2 = pure::sc_index(key, req.a_ghr, 2);
                        let c0 = self.read_sc_merged(0, i0);
                        let c1 = self.read_sc_merged(1, i1);
                        let c2 = self.read_sc_merged(2, i2);
                        let sc = pure::eval_sc_slot(
                            a_provs[s].value,
                            c0,
                            c1,
                            c2,
                            [i0 as u16, i1 as u16, i2 as u16],
                        );
                        if sc.raw_taken {
                            resp.a_raw_taken_mask |= bit;
                        }
                        if sc.final_taken {
                            resp.a_final_taken_mask |= bit;
                        }
                        if sc.sc_participated {
                            resp.a_sc_part_mask |= bit;
                        }
                        if sc.low_margin {
                            resp.a_low_margin_mask |= bit;
                        }
                        if sc.flipped {
                            resp.a_sc_flipped_mask |= bit;
                        }
                    }
                    s = s.wrapping_add(1);
                }

                // Sparse B conditional slot (0 or 1 conditional, requires disjoint bit-5 bank).
                resp.b_present = req.b_present;
                resp.token_b = req.token_b;
                resp.b_cond_slot = req.b_cond_slot;
                resp.b_provider = b_prov;
                if req.b_present && req.b_cond_valid {
                    if !pure::paired_banks_disjoint(req.a_window_base, req.b_window_base) {
                        resp.b_bank_conflict = true;
                        resp.b_evidence_valid = false;
                    } else if (req.b_cond_slot as usize) < FT_SIZE_SLOTS {
                        let key = req
                            .b_window_base
                            .wrapping_add((req.b_cond_slot as u64).wrapping_mul(2));
                        let i0 = pure::sc_index(key, req.b_ghr, 0);
                        let i1 = pure::sc_index(key, req.b_ghr, 1);
                        let i2 = pure::sc_index(key, req.b_ghr, 2);
                        let c0 = self.read_sc_merged(0, i0);
                        let c1 = self.read_sc_merged(1, i1);
                        let c2 = self.read_sc_merged(2, i2);
                        let sc = pure::eval_sc_slot(
                            b_prov.value,
                            c0,
                            c1,
                            c2,
                            [i0 as u16, i1 as u16, i2 as u16],
                        );
                        resp.b_evidence_valid = true;
                        resp.b_raw_taken = sc.raw_taken;
                        resp.b_final_taken = sc.final_taken;
                        resp.b_sc_participated = sc.sc_participated;
                        resp.b_low_margin = sc.low_margin;
                        resp.b_sc_flipped = sc.flipped;
                    }
                }
                self.stage3_raw = resp;
                self.stage3_b_cancelled = false;
            } else {
                self.stage3_raw = PAIRED_TAGE_SC_RESP_EMPTY;
                self.stage3_b_cancelled = false;
            }
        } else {
            self.stage3_raw = PAIRED_TAGE_SC_RESP_EMPTY;
            self.stage3_b_cancelled = false;
        }
    }
}
