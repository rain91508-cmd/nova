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
use ratchet::{cl_component, cl_impl, Bits, ClTrace, Pending};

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
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TageWindowReq {
    pub keys: [u64; FT_SIZE_SLOTS],
    pub count: usize,
    pub h_i: [u16; TAGE_NUM_TABLES],
    pub path_mode: bool,
    pub branch_keys: [u64; FT_SIZE_SLOTS],
    pub branch_count: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TageStage1Req {
    pub count: usize,
    pub indices: [[usize; TAGE_NUM_TABLES]; FT_SIZE_SLOTS],
    pub tags: [[u16; TAGE_NUM_TABLES]; FT_SIZE_SLOTS],
    pub base_indices: [usize; FT_SIZE_SLOTS],
    pub h_i: [u16; TAGE_NUM_TABLES],
    pub id: u64,
}

pub const TAGE_STAGE1_EMPTY: TageStage1Req = TageStage1Req {
    count: 0,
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
    pub slots: [TageSlotReads; FT_SIZE_SLOTS],
    pub h_i: [u16; TAGE_NUM_TABLES],
    pub id: u64,
}

pub const TAGE_STAGE2_EMPTY: TageStage2Reads = TageStage2Reads {
    count: 0,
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
        }
    }

    pub fn empty_ckpt() -> TageCheckpoint {
        TAGE_CKPT_EMPTY
    }
}

#[cl_component]
pub struct TageV2CL<
    const TABLE_SIZE: usize = TAGE_TAGGED_TABLES,
    const BANKS: usize = TAGE_BANKS,
    const BUF_DEPTH: usize = TAGE_TRAIN_BUF_DEPTH,
> {
    // 8 tagged tables + 1 base table.
    #[state(default = [[TAGE_ENTRY_INVALID; TABLE_SIZE]; TAGE_NUM_TABLES])]
    pub entries: [[TageEntry; TABLE_SIZE]; TAGE_NUM_TABLES],
    #[state(default = [0; TABLE_SIZE])]
    pub base: [u8; TABLE_SIZE],

    // Per-(array, bank) FIFO write buffers (array 0..7 tagged, array 8 base).
    #[state(default = [[[TAGE_BUF_EMPTY; BUF_DEPTH]; BANKS]; TAGE_NUM_ARRAYS])]
    pub buffers: [[[TageBufSlot; BUF_DEPTH]; BANKS]; TAGE_NUM_ARRAYS],

    // 4-stage pipeline registers.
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
    #[state(default = false)]
    stage3_valid: bool,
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
    pending_finalize: Pending<TageFinalizePathReq>,
    #[pending]
    pending_retry_path: Pending<()>,
    #[pending]
    pending_squash_path: Pending<TageSquashPathReq>,
}

impl<const TABLE_SIZE: usize, const BANKS: usize, const BUF_DEPTH: usize>
    TageV2CL<TABLE_SIZE, BANKS, BUF_DEPTH>
{
    pub fn construct() -> Self {
        assert!(TABLE_SIZE > 0 && TABLE_SIZE <= TAGE_TAGGED_TABLES);
        assert!(BANKS > 0 && BANKS.is_power_of_two());
        assert!(BUF_DEPTH > 0);
        Self::cl_new()
    }
}

#[cl_impl]
impl<const TABLE_SIZE: usize, const BANKS: usize, const BUF_DEPTH: usize>
    TageV2CL<TABLE_SIZE, BANKS, BUF_DEPTH>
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

    #[callee(rdy = !self.pending_window.valid() && (!self.stage1_valid || !self.stage2_valid || !self.stage3_valid || self.pending_result_consumed.valid()))]
    pub fn window_at_req(&mut self, req: TageWindowReq) {
        self.pending_window.set(req);
    }

    #[callee(rdy = self.stage3_valid && !self.pending_result_consumed.valid(), vis = bypass)]
    pub fn window_result_req(&mut self) -> Option<TageWindowResult> {
        if !self.stage3_valid || self.pending_result_consumed.valid() {
            return None;
        }
        self.pending_result_consumed.set(());
        Some(self.stage3_result)
    }

    #[callee]
    pub fn flush_pipeline_req(&mut self) {
        self.pending_flush.set(());
    }

    #[callee(rdy = !self.pending_finalize.valid())]
    pub fn finalize_path_req(&mut self, req: TageFinalizePathReq) {
        self.pending_finalize.set(req);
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
        if let Some(fin) = self.pending_finalize.try_consume() {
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

        // 4-stage pipeline view (flush presents an empty pipeline view).
        let flushed = self.pending_flush.try_consume().is_some();
        let consumed = self.pending_result_consumed.try_consume().is_some() && !flushed;
        let s1_v = self.stage1_valid && !flushed;
        let s2_v = self.stage2_valid && !flushed;
        let s3_v = self.stage3_valid && !flushed;
        let s3_accept = s2_v && (!s3_v || consumed);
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
            self.stage3_valid = true;
        } else if s3_v && !consumed {
            // hold stage3
        } else {
            self.stage3_result = TAGE_WINDOW_RESULT_EMPTY;
            self.stage3_valid = false;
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
                slots: reads,
                h_i: self.stage1_req.h_i,
                id: self.stage1_req.id,
            };
            self.stage2_valid = true;
        } else if s2_v && !s3_accept {
            // hold stage2
        } else {
            self.stage2_reads = TAGE_STAGE2_EMPTY;
            self.stage2_valid = false;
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
            } else {
                self.stage1_req = TAGE_STAGE1_EMPTY;
                self.stage1_valid = false;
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
