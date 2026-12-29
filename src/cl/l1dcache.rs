//! L1DCacheCL: VIPT, buffered write-through, never-dirty L1 data cache with
//! Sbuffer (ADR 0045), two-phase VIPT VA-probe + ADR 0059 cancel leg, dual-
//! trigger CBO maintenance, and push-only PL2 refills, converted from
//! `l1dcache_cl.py` (`L1DCache_Block_Spec.md`).

use crate::cl::params::{CACHE_BLK_SIZE, DCACHE_READ_PORTS, RESPONSE_BUFFER_DEPTH};
use crate::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, EvictNotify, L1DPL2LoadReq, L1DPL2LoadResp,
    L1DPL2StoreReq, L1DPL2StoreResp, LoadDCacheResp, LoadToDCacheReq, PL2RefillPush,
    DcacheBankByte, StoreDCacheResp, StoreToDCacheReq, VAProbeCancel, VAProbePA, VAProbeReq,
    VAProbeResp, CACHE_LINE_ZERO, CBO_CLEAN, CBO_FLUSH, CBO_INVAL, CBO_NONE, CBO_ZERO,
    DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO, MEM_TYPE_CACHEABLE,
};
use ratchet::{cl_component, cl_impl, Caller, ClTrace, Pending, PendingBatch};

pub const L1D_NUM_SBUF_LINES: usize = 16;
pub const L1D_EVICT_STAGE_CAP: usize = 3;
pub const L1D_EVICT_Q_DEPTH: usize = 4;
pub const L1D_ACK_Q_DEPTH: usize = 2;

/// Outstanding NC/IO/exclusive load keys (§3.1 bypass class). The PL2
/// response (§1.9) carries no memory-type echo, so the relay (§3.5)
/// classifies by the key L1DCache itself issued: a bypass key relays
/// system bytes unmodified, any other key is a cacheable miss whose
/// bytes take the §3.9 Sbuffer overlay. Depth covers the PL2 NC slot
/// pool with margin; a full table backpressures bypass issue (rare
/// case stalls, no CAM growth for queue depth elsewhere).
pub const L1D_BYPASS_DEPTH: usize = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct BypassEntry {
    valid: bool,
    idx: usize,
    is_frag1: bool,
}

const CHAN_PROBE: u8 = 0;
const CHAN_LOAD: u8 = 1;
const CHAN_STORE: u8 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct ProbeEntry {
    pub valid: bool,
    pub tag: usize,
    pub index: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct RespEntry {
    chan: u8,
    key: usize,
    is_frag1: bool,
    data: u64,
    beat_data: [u8; 16],
    exok: bool,
    hit: bool,
    fault: u16,
    cflow_hint: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct SbufEntry {
    pub valid: bool,
    pub line_addr: u64,
    pub line_data: CacheLineBytes,
    pub line_mask: u64,
    pub ordered: bool,
    pub stamp: u64,
}

pub const SBUF_ENTRY_EMPTY: SbufEntry = SbufEntry {
    valid: false,
    line_addr: 0,
    line_data: CACHE_LINE_ZERO,
    line_mask: 0,
    ordered: false,
    stamp: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct SbufAbsorb {
    line_addr: u64,
    entry_idx: usize,
    alloc: bool,
    offset: usize,
    size: usize,
    data: u64,
    use_bank_map: bool,
    beat_data: [u8; 16],
    bank_map: [DcacheBankByte; 16],
    ordered: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct DrainOp {
    entry_idx: usize,
    merge_index: Option<usize>,
    merge_way: usize,
    line_data: CacheLineBytes,
    line_mask: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct TouchOp {
    index: usize,
    way: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct InvalOp {
    index: usize,
    way: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct RefillCommitOp {
    line_addr: u64,
    victim_way: usize,
    fresh_data: CacheLineBytes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct L1DStepDelta<const N_RD: usize, const RESP_DEPTH: usize> {
    fifo_pop_count: usize,
    fifo_push_count: usize,
    fifo_push: [RespEntry; RESP_DEPTH],
    evict_pop_count: usize,
    evict_push_count: usize,
    evict_push: [u64; L1D_EVICT_STAGE_CAP],
    ack_pop_count: usize,
    ack_push_count: usize,
    ack_push: [u16; L1D_ACK_Q_DEPTH],
    inval_count: usize,
    invals: [InvalOp; 2],
    sbuf_absorb: Option<SbufAbsorb>,
    sbuf_drop_idx: [Option<usize>; 2],
    sbuf_drain: Option<DrainOp>,
    touch_count: usize,
    touches: [TouchOp; N_RD],
    refill_commit: Option<RefillCommitOp>,
    next_held_load: [Option<LoadToDCacheReq>; N_RD],
    next_held_store: Option<StoreToDCacheReq>,
    next_held_pl2_load_resp: Option<L1DPL2LoadResp>,
    next_held_pl2_store_resp: Option<L1DPL2StoreResp>,
    next_held_ctrl_cmd: Option<CacheCtrlCmd>,
    next_probe_track: [ProbeEntry; N_RD],
    next_bypass: [BypassEntry; L1D_BYPASS_DEPTH],
}

#[ratchet::cl_pure]
pub mod pure {
    use super::SbufEntry;
    use crate::cl::params::CACHE_BLK_SIZE;
    use crate::cl::types::{
        CacheLineBytes, DcacheBankByte, StoreToDCacheReq, CACHE_LINE_ZERO, CBO_NONE, CBO_ZERO,
        DCACHE_BEAT_ZERO, MEM_TYPE_CACHEABLE,
    };

    pub fn line_addr_of(addr: u64) -> u64 {
        addr & !((CACHE_BLK_SIZE as u64).wrapping_sub(1))
    }

    pub fn byte_offset(addr: u64) -> usize {
        (addr as usize) & (CACHE_BLK_SIZE - 1)
    }

    pub fn extract_index(addr: u64, num_sets: usize) -> usize {
        (addr.wrapping_shr(6) as usize) & (num_sets.wrapping_sub(1))
    }

    pub fn extract_tag(addr: u64, index_bits: u32) -> u64 {
        addr.wrapping_shr(6u32.wrapping_add(index_bits))
    }

    pub fn line_addr_from(tag: u64, index: usize, index_bits: u32) -> u64 {
        tag.wrapping_shl(6u32.wrapping_add(index_bits)) | (index as u64).wrapping_shl(6)
    }

    pub fn span_mask(offset: usize, size: usize) -> u64 {
        if size >= 64 {
            !0u64
        } else if size == 0 {
            0u64
        } else {
            ((1u64.wrapping_shl(size as u32)).wrapping_sub(1)).wrapping_shl(offset as u32)
        }
    }

    pub fn extract_bytes(line: &CacheLineBytes, offset: usize, size: usize) -> u64 {
        let mut out = 0u64;
        let mut i = 0;
        while i < size && i < 8 && offset.wrapping_add(i) < CACHE_BLK_SIZE {
            out |= (line[offset.wrapping_add(i)] as u64).wrapping_shl(i.wrapping_mul(8) as u32);
            i += 1;
        }
        out
    }

    pub fn extract_word(line: &CacheLineBytes, addr: u64) -> u64 {
        let woff = byte_offset(addr) & !7usize;
        extract_bytes(line, woff, 8)
    }

    pub fn merge_bytes(
        mut line: CacheLineBytes,
        offset: usize,
        size: usize,
        data: u64,
    ) -> CacheLineBytes {
        let mut i = 0;
        while i < size && offset.wrapping_add(i) < CACHE_BLK_SIZE {
            let b = if i < 8 {
                (data.wrapping_shr(i.wrapping_mul(8) as u32) & 0xFF) as u8
            } else {
                0u8
            };
            line[offset.wrapping_add(i)] = b;
            i += 1;
        }
        line
    }

    pub fn overlay_lines(
        base: &CacheLineBytes,
        over: &CacheLineBytes,
        mask: u64,
    ) -> CacheLineBytes {
        let mut out = *base;
        let mut i = 0;
        while i < CACHE_BLK_SIZE {
            if (mask.wrapping_shr(i as u32) & 1) != 0 {
                out[i] = over[i];
            }
            i += 1;
        }
        out
    }

    /// E3: expand 16-bank `bank_map` into 64-bit line byte mask.
    pub fn bank_map_mask(bm: &[DcacheBankByte; 16]) -> u64 {
        let mut mask = 0u64;
        let mut n = 0usize;
        while n < 16 {
            if bm[n].present {
                let off = n.wrapping_add(16usize.wrapping_mul(bm[n].bankaddr as usize));
                if off < CACHE_BLK_SIZE {
                    mask |= 1u64.wrapping_shl(off as u32);
                }
            }
            n += 1;
        }
        mask
    }

    /// E3: extract VLENB (16-byte) beat from 64B cache line using `bank_map`.
    pub fn extract_beat_bytes(line: &CacheLineBytes, bm: &[DcacheBankByte; 16]) -> [u8; 16] {
        let mut out = DCACHE_BEAT_ZERO;
        let mut n = 0usize;
        while n < 16 {
            if bm[n].present {
                let off = n.wrapping_add(16usize.wrapping_mul(bm[n].bankaddr as usize));
                if off < CACHE_BLK_SIZE {
                    out[n] = line[off];
                }
            }
            n += 1;
        }
        out
    }

    /// E3: overlay Sbuffer-fresh bytes onto a PL2-returned VLENB beat using `bank_map`.
    pub fn overlay_beat_bytes(
        mut beat: [u8; 16],
        bm: &[DcacheBankByte; 16],
        sbuf_data: &CacheLineBytes,
        sbuf_mask: u64,
    ) -> [u8; 16] {
        let mut n = 0usize;
        while n < 16 {
            if bm[n].present {
                let off = n.wrapping_add(16usize.wrapping_mul(bm[n].bankaddr as usize));
                if off < CACHE_BLK_SIZE && ((sbuf_mask.wrapping_shr(off as u32)) & 1) != 0 {
                    beat[n] = sbuf_data[off];
                }
            }
            n += 1;
        }
        beat
    }

    /// E3: merge VLENB (16-byte) beat into 64B cache line using `bank_map`.
    pub fn merge_beat_bytes(
        mut line: CacheLineBytes,
        beat: &[u8; 16],
        bm: &[DcacheBankByte; 16],
    ) -> CacheLineBytes {
        let mut n = 0usize;
        while n < 16 {
            if bm[n].present {
                let off = n.wrapping_add(16usize.wrapping_mul(bm[n].bankaddr as usize));
                if off < CACHE_BLK_SIZE {
                    line[off] = beat[n];
                }
            }
            n += 1;
        }
        line
    }

    pub fn is_zero_block(req: &StoreToDCacheReq) -> bool {
        req.cbo_type == CBO_ZERO && (req.size as usize) == CACHE_BLK_SIZE
    }

    pub fn is_absorbable(req: &StoreToDCacheReq) -> bool {
        // §3.2: an exclusive store uses the ordered path, never the Sbuffer.
        req.memory_type == MEM_TYPE_CACHEABLE
            && !req.excl
            && (req.cbo_type == CBO_NONE || req.cbo_type == CBO_ZERO)
    }

    /// `(offset, size, data)` of a store's merge effect (normalizes `cbo.zero` block form).
    pub fn store_effect(req: &StoreToDCacheReq) -> (usize, usize, u64) {
        if is_zero_block(req) {
            (0, CACHE_BLK_SIZE, 0)
        } else if req.cbo_type == CBO_ZERO {
            // §3.6: ZERO supplies zero bytes for the selected span; the
            // payload data field is not absorbed at any span size.
            (byte_offset(req.phys_addr), req.size as usize, 0)
        } else {
            (byte_offset(req.phys_addr), req.size as usize, req.data)
        }
    }

    pub fn plru_walk(bits: u32, levels: usize, assoc: usize) -> usize {
        let mut node = 0usize;
        let mut d = 0;
        while d < levels {
            let bit = (bits.wrapping_shr(node as u32) & 1) as usize;
            node = node.wrapping_mul(2).wrapping_add(1).wrapping_add(bit);
            d += 1;
        }
        node.wrapping_sub(assoc.wrapping_sub(1))
    }

    pub fn plru_touch_bits(mut bits: u32, way: usize, levels: usize) -> u32 {
        let mut node = 0usize;
        let mut level = 0;
        while level < levels {
            let shift = levels.wrapping_sub(1).wrapping_sub(level) as u32;
            let bit = way.wrapping_shr(shift) & 1;
            bits &= !(1u32.wrapping_shl(node as u32));
            bits |= ((1usize.wrapping_sub(bit)) as u32).wrapping_shl(node as u32);
            node = node.wrapping_mul(2).wrapping_add(1).wrapping_add(bit);
            level += 1;
        }
        bits
    }

    pub fn sbuf_victim(sel_bits: u32, levels: usize, num_sbuf: usize, drainable: &[bool]) -> usize {
        let mut node = 0usize;
        let mut d = 0;
        while d < levels {
            let bit = (sel_bits.wrapping_shr(node as u32) & 1) as usize;
            let pref = node.wrapping_mul(2).wrapping_add(1).wrapping_add(bit);
            let other = node.wrapping_mul(2).wrapping_add(2).wrapping_sub(bit);
            let span = 1usize.wrapping_shl(levels.wrapping_sub(d.wrapping_add(1)) as u32);
            let level_base = (1usize.wrapping_shl(d.wrapping_add(1) as u32)).wrapping_sub(1);
            let base = pref.wrapping_sub(level_base).wrapping_mul(span);
            let mut pref_any = false;
            let mut i = 0;
            while i < num_sbuf {
                if i >= base && i < base.wrapping_add(span) && drainable[i] {
                    pref_any = true;
                    break;
                }
                i += 1;
            }
            node = if pref_any { pref } else { other };
            d += 1;
        }
        node.wrapping_sub(num_sbuf.wrapping_sub(1))
    }

    /// Compute freshest buffered `(line_data, byte_mask)` for `line_addr`
    /// combining committed `state_sbuf` + same-cycle absorb/intake store.
    pub fn sbuf_fresh(
        line_addr: u64,
        sbuf: &[SbufEntry],
        intake_store: Option<StoreToDCacheReq>,
    ) -> (CacheLineBytes, u64) {
        let mut data = CACHE_LINE_ZERO;
        let mut mask = 0u64;
        let mut i = 0;
        while i < sbuf.len() {
            let e = sbuf[i];
            if e.valid && e.line_addr == line_addr {
                data = overlay_lines(&data, &e.line_data, e.line_mask);
                mask |= e.line_mask;
                break;
            }
            i += 1;
        }
        if let Some(st) = intake_store {
            if is_absorbable(&st) && line_addr_of(st.phys_addr) == line_addr {
                if st.use_bank_map && !is_zero_block(&st) {
                    let sm = bank_map_mask(&st.bank_map);
                    // §3.6: a bank-mapped ZERO supplies zero beat bytes.
                    let beat = if st.cbo_type == CBO_ZERO {
                        DCACHE_BEAT_ZERO
                    } else {
                        st.beat_data
                    };
                    data = merge_beat_bytes(data, &beat, &st.bank_map);
                    mask |= sm;
                } else {
                    let (off, sz, sd) = store_effect(&st);
                    let sm = span_mask(off, sz);
                    data = merge_bytes(data, off, sz, sd);
                    mask |= sm;
                }
            }
        }
        (data, mask)
    }

    /// Overlay PL2 load-miss response payload with freshest Sbuffer bytes over
    /// the echoed `(phys_addr, size)` span.
    pub fn overlay_payload(
        payload: u64,
        phys_addr: u64,
        size: usize,
        fresh_data: &CacheLineBytes,
        fresh_mask: u64,
    ) -> u64 {
        let off = byte_offset(phys_addr);
        let mut out = 0u64;
        let mut i = 0;
        while i < size && i < 8 && off.wrapping_add(i) < CACHE_BLK_SIZE {
            let byte_pos = off.wrapping_add(i);
            let b = if (fresh_mask.wrapping_shr(byte_pos as u32) & 1) != 0 {
                fresh_data[byte_pos]
            } else {
                (payload.wrapping_shr(i.wrapping_mul(8) as u32) & 0xFF) as u8
            };
            out |= (b as u64).wrapping_shl(i.wrapping_mul(8) as u32);
            i += 1;
        }
        out
    }
}

#[cl_component]
pub struct L1DCacheCL<
    const NUM_SETS: usize = 64,
    const ASSOC: usize = 8,
    const N_RD: usize = DCACHE_READ_PORTS,
    const RESP_DEPTH: usize = RESPONSE_BUFFER_DEPTH,
    const NUM_SBUF: usize = L1D_NUM_SBUF_LINES,
> {
    // Tag/data arrays (never dirty — I1) + tree-PLRU replacement bits.
    #[state(default = [[false; ASSOC]; NUM_SETS])]
    pub state_tag_valid: [[bool; ASSOC]; NUM_SETS],
    #[state(default = [[0; ASSOC]; NUM_SETS])]
    pub state_tag_tag: [[u64; ASSOC]; NUM_SETS],
    #[state(default = [[CACHE_LINE_ZERO; ASSOC]; NUM_SETS])]
    pub state_data: [[CacheLineBytes; ASSOC]; NUM_SETS],
    #[state(default = [0; NUM_SETS])]
    pub state_repl_bits: [u32; NUM_SETS],

    // Sbuffer (ADR 0045).
    #[state(default = [SBUF_ENTRY_EMPTY; NUM_SBUF])]
    pub state_sbuf: [SbufEntry; NUM_SBUF],
    #[state(default = 0)]
    pub state_sbuf_stamp: u64,
    #[state(default = [SBUF_ENTRY_EMPTY; 2])]
    state_recent_drain: [SbufEntry; 2],
    #[state(default = 0)]
    pub state_sbuf_sel: u32,

    // Response FIFO + evict_notify / cache_ctrl_ack staging queues.
    #[state(default = [RespEntry { chan: 0, key: 0, is_frag1: false, data: 0, beat_data: DCACHE_BEAT_ZERO, exok: false, hit: false, fault: 0, cflow_hint: 0 }; RESP_DEPTH])]
    state_fifo_data: [RespEntry; RESP_DEPTH],
    #[state(default = 0)]
    pub state_fifo_head: usize,
    #[state(default = 0)]
    pub state_fifo_count: usize,

    #[state(default = [0; L1D_EVICT_Q_DEPTH])]
    state_evict_data: [u64; L1D_EVICT_Q_DEPTH],
    #[state(default = 0)]
    pub state_evict_head: usize,
    #[state(default = 0)]
    pub state_evict_count: usize,

    #[state(default = [0; L1D_ACK_Q_DEPTH])]
    state_ack_data: [u16; L1D_ACK_Q_DEPTH],
    #[state(default = 0)]
    pub state_ack_head: usize,
    #[state(default = 0)]
    pub state_ack_count: usize,

    // Multi-cycle parked probes & backpressured intake holds (I10 zero-drop).
    #[state(default = [ProbeEntry { valid: false, tag: 0, index: 0 }; N_RD])]
    pub state_probe_track: [ProbeEntry; N_RD],
    #[state(default = [BypassEntry { valid: false, idx: 0, is_frag1: false }; L1D_BYPASS_DEPTH])]
    state_bypass: [BypassEntry; L1D_BYPASS_DEPTH],
    #[state(default = [None; N_RD])]
    state_held_load: [Option<LoadToDCacheReq>; N_RD],
    #[state(default = None)]
    state_held_store: Option<StoreToDCacheReq>,
    #[state(default = None)]
    state_held_pl2_load_resp: Option<L1DPL2LoadResp>,
    #[state(default = None)]
    state_held_pl2_store_resp: Option<L1DPL2StoreResp>,
    #[state(default = None)]
    state_held_ctrl_cmd: Option<CacheCtrlCmd>,

    // Layer-1 intake pending buffers (`vis = bypass` -> visible in `up_process`).
    #[pending(vis = bypass)]
    pending_load_req: PendingBatch<LoadToDCacheReq, N_RD>,
    #[pending(vis = bypass)]
    pending_store_req: Pending<StoreToDCacheReq>,
    #[pending(vis = bypass)]
    pending_probe_req: PendingBatch<VAProbeReq, N_RD>,
    #[pending(vis = bypass)]
    pending_probe_pa: PendingBatch<VAProbePA, N_RD>,
    #[pending(vis = bypass)]
    pending_probe_cancel: PendingBatch<VAProbeCancel, N_RD>,
    #[pending(vis = bypass)]
    pending_pl2_load_resp: Pending<L1DPL2LoadResp>,
    #[pending(vis = bypass)]
    pending_pl2_store_resp: Pending<L1DPL2StoreResp>,
    #[pending(vis = bypass)]
    pending_refill: Pending<PL2RefillPush>,
    #[pending(vis = bypass)]
    pending_ctrl_cmd: Pending<CacheCtrlCmd>,

    // Staged commit delta.
    #[pending]
    next_step: Pending<L1DStepDelta<N_RD, RESP_DEPTH>>,

    // Caller outputs.
    #[caller]
    pub lsq_dcache_va_probe_resp: Caller<VAProbeResp, ()>,
    #[caller]
    pub lsq_dcache_load_resp: Caller<LoadDCacheResp, ()>,
    #[caller]
    pub lsq_dcache_store_resp: Caller<StoreDCacheResp, ()>,
    #[caller]
    pub l1d_pl2_load_req: Caller<L1DPL2LoadReq, ()>,
    #[caller]
    pub l1d_pl2_store_req: Caller<L1DPL2StoreReq, ()>,
    #[caller]
    pub cache_ctrl_ack: Caller<CacheCtrlAck, ()>,
    #[caller]
    pub evict_notify: Caller<EvictNotify, ()>,

    // Construct-time derived constants.
    pub index_bits: u32,
    pub assoc_levels: usize,
    pub sbuf_levels: usize,
}

impl<
        const NUM_SETS: usize,
        const ASSOC: usize,
        const N_RD: usize,
        const RESP_DEPTH: usize,
        const NUM_SBUF: usize,
    > L1DCacheCL<NUM_SETS, ASSOC, N_RD, RESP_DEPTH, NUM_SBUF>
{
    pub fn construct() -> Self {
        assert!(NUM_SETS.is_power_of_two() && NUM_SETS >= 2, "L1DCacheCL: NUM_SETS must be pow2 and at least two (spec 7.1)");
        assert!(ASSOC.is_power_of_two() && ASSOC >= 2, "L1DCacheCL: ASSOC must be pow2 and at least two (spec 7.1)");
        assert!(NUM_SBUF.is_power_of_two(), "L1DCacheCL: NUM_SBUF must be pow2");
        assert!(
            NUM_SETS * CACHE_BLK_SIZE <= 4096,
            "L1DCacheCL: no-alias VIPT violated (I2): NUM_SETS*64={} > 4096",
            NUM_SETS * CACHE_BLK_SIZE
        );
        assert!(N_RD >= 1, "L1DCacheCL: load width must be positive (spec 7.1)");
        assert!(RESP_DEPTH >= N_RD * 4, "L1DCacheCL: RESP_DEPTH must hold at least R x 4 entries (spec 7.1)");
        let index_bits = NUM_SETS.trailing_zeros();
        let assoc_levels = ASSOC.trailing_zeros() as usize;
        let sbuf_levels = NUM_SBUF.trailing_zeros() as usize;
        Self::cl_new(index_bits, assoc_levels, sbuf_levels)
    }

    /// §1.16 host-side per-byte-lane freshest view of `line_addr`
    /// `(line_data, byte_cover_mask)` for out-of-band I-fill / MMU PTW reads.
    /// Read-only (no PLRU touch, no state mutation).
    pub fn peek_line(&self, line_addr: u64) -> Option<(CacheLineBytes, u64)> {
        let la = pure::line_addr_of(line_addr);
        let index = pure::extract_index(la, NUM_SETS);
        let tg = pure::extract_tag(la, self.index_bits);
        let mut arr_line: Option<CacheLineBytes> = None;
        for w in 0..ASSOC {
            if self.state_tag_valid[index][w] && self.state_tag_tag[index][w] == tg {
                arr_line = Some(self.state_data[index][w]);
                break;
            }
        }
        let (fd, fm) = pure::sbuf_fresh(la, &self.state_sbuf, self.state_held_store);
        match arr_line {
            None => {
                if fm != 0 {
                    Some((fd, fm))
                } else {
                    None
                }
            }
            Some(line) => Some((pure::overlay_lines(&line, &fd, fm), u64::MAX)),
        }
    }

    /// Host/TB coherent 8-byte update for Svadu A/D CAS writes (`mmu_pl2_ad_write`):
    /// updates any matching resident L1D line and Sbuffer entry so subsequent
    /// `peek_line` / cache reads observe the updated PTE.
    pub fn patch_word(&mut self, paddr: u64, val: u64) {
        let pa = paddr & !0x7u64;
        let la = pure::line_addr_of(pa);
        let off = pure::byte_offset(pa);
        let index = pure::extract_index(la, NUM_SETS);
        let tg = pure::extract_tag(la, self.index_bits);
        let bytes = val.to_le_bytes();
        for w in 0..ASSOC {
            if self.state_tag_valid[index][w] && self.state_tag_tag[index][w] == tg {
                self.state_data[index][w][off..off + 8].copy_from_slice(&bytes);
            }
        }
        let wmask = pure::span_mask(off, 8);
        for i in 0..2 {
            if self.state_recent_drain[i].valid && self.state_recent_drain[i].line_addr == la {
                self.state_recent_drain[i].line_data[off..off + 8].copy_from_slice(&bytes);
                self.state_recent_drain[i].line_mask |= wmask;
            }
        }
        for i in 0..NUM_SBUF {
            if self.state_sbuf[i].valid && self.state_sbuf[i].line_addr == la {
                self.state_sbuf[i].line_data[off..off + 8].copy_from_slice(&bytes);
                self.state_sbuf[i].line_mask |= wmask;
            }
        }
    }
}

#[cl_impl]
impl<
        const NUM_SETS: usize,
        const ASSOC: usize,
        const N_RD: usize,
        const RESP_DEPTH: usize,
        const NUM_SBUF: usize,
    > L1DCacheCL<NUM_SETS, ASSOC, N_RD, RESP_DEPTH, NUM_SBUF>
{
    fn held_load_free_slots(&self) -> usize {
        let mut free = 0usize;
        let mut i = 0;
        while i < N_RD {
            if self.state_held_load[i].is_none() {
                free = free.wrapping_add(1);
            }
            i += 1;
        }
        free
    }

    fn probe_track_free_slots(&self) -> usize {
        let mut free = 0usize;
        let mut i = 0;
        while i < N_RD {
            if !self.state_probe_track[i].valid {
                free = free.wrapping_add(1);
            }
            i += 1;
        }
        free
    }

    fn evict_room(&self, threshold: usize) -> bool {
        let cap = L1D_EVICT_Q_DEPTH;
        cap.wrapping_sub(self.state_evict_count) >= threshold
    }

    /// §1.17 status query: true iff no live Sbuffer entry exists (ADR-0045 fence gate).
    #[callee]
    pub fn sbuf_empty(&self) -> bool {
        let mut i = 0;
        while i < NUM_SBUF {
            if self.state_sbuf[i].valid {
                return false;
            }
            i += 1;
        }
        true
    }

    #[callee(rdy = self.pending_load_req.len() < self.held_load_free_slots() && self.state_fifo_count < RESP_DEPTH, vis = bypass)]
    pub fn lsq_dcache_load_pa_req(&mut self, msg: LoadToDCacheReq) {
        self.pending_load_req.push(msg);
    }

    #[callee(rdy = !self.pending_store_req.valid() && self.state_held_store.is_none() && self.state_fifo_count < RESP_DEPTH && self.evict_room(2), vis = bypass)]
    pub fn lsq_dcache_store_pa_req(&mut self, msg: StoreToDCacheReq) {
        self.pending_store_req.set(msg);
    }

    #[callee(rdy = self.pending_probe_req.len() < self.probe_track_free_slots(), vis = bypass)]
    pub fn lsq_dcache_va_probe_req(&mut self, msg: VAProbeReq) {
        self.pending_probe_req.push(msg);
    }

    #[callee(rdy = self.pending_probe_pa.len() < N_RD && self.state_fifo_count < RESP_DEPTH, vis = bypass)]
    pub fn lsq_dcache_va_probe_pa(&mut self, msg: VAProbePA) {
        self.pending_probe_pa.push(msg);
    }

    #[callee(rdy = self.pending_probe_cancel.len() < N_RD && self.state_fifo_count < RESP_DEPTH, vis = bypass)]
    pub fn lsq_dcache_va_probe_cancel(&mut self, msg: VAProbeCancel) {
        self.pending_probe_cancel.push(msg);
    }

    #[callee(rdy = !self.pending_pl2_load_resp.valid() && self.state_held_pl2_load_resp.is_none() && self.state_fifo_count < RESP_DEPTH, vis = bypass)]
    pub fn l1d_pl2_load_resp(&mut self, msg: L1DPL2LoadResp) {
        self.pending_pl2_load_resp.set(msg);
    }

    #[callee(rdy = !self.pending_pl2_store_resp.valid() && self.state_held_pl2_store_resp.is_none() && self.state_fifo_count < RESP_DEPTH, vis = bypass)]
    pub fn l1d_pl2_store_resp(&mut self, msg: L1DPL2StoreResp) {
        self.pending_pl2_store_resp.set(msg);
    }

    #[callee(rdy = !self.pending_refill.valid() && self.evict_room(1), vis = bypass)]
    pub fn pl2_refill_push(&mut self, msg: PL2RefillPush) {
        self.pending_refill.set(msg);
    }

    #[callee(rdy = !self.pending_ctrl_cmd.valid() && self.state_held_ctrl_cmd.is_none() && self.evict_room(3) && self.state_ack_count < L1D_ACK_Q_DEPTH, vis = bypass)]
    pub fn cache_ctrl_cmd(&mut self, msg: CacheCtrlCmd) {
        self.pending_ctrl_cmd.set(msg);
    }

    /// Unified Phase A (refill stage) -> Phase B (classify/absorb/forward/cbo)
    /// -> Phase B2 (Sbuffer drain) -> Phase C (response & notification drain).
    #[once]
    pub fn up_process(&mut self) {
        let idx_bits = self.index_bits;
        let a_lvls = self.assoc_levels;
        // ---- Staging accumulators for #[commit] ----
        let mut fifo_push = [RespEntry {
            chan: 0,
            key: 0,
            is_frag1: false,
            data: 0,
            beat_data: DCACHE_BEAT_ZERO,
            exok: false,
            hit: false,
            fault: 0,
            cflow_hint: 0,
        }; RESP_DEPTH];
        let mut fifo_push_count = 0usize;

        let mut evict_push = [0u64; L1D_EVICT_STAGE_CAP];
        let mut evict_push_count = 0usize;

        let mut ack_push = [0u16; L1D_ACK_Q_DEPTH];
        let mut ack_push_count = 0usize;

        let mut invals = [InvalOp { index: 0, way: 0 }; 2];
        let mut inval_count = 0usize;

        let mut touches = [TouchOp { index: 0, way: 0 }; N_RD];
        let mut touch_count = 0usize;

        let mut sbuf_absorb: Option<SbufAbsorb> = None;
        let mut sbuf_drop_idx: [Option<usize>; 2] = [None, None];
        let mut sbuf_prio_idx: Option<usize> = None;
        let mut store_beat_used = false;

        // Merge Layer-1 intake into working slots (held + new).
        let mut work_loads = self.state_held_load;
        for req in self.pending_load_req.drain() {
            let mut i = 0;
            while i < N_RD {
                if work_loads[i].is_none() {
                    work_loads[i] = Some(req);
                    break;
                }
                i += 1;
            }
        }
        let mut work_store = match self.state_held_store {
            Some(s) => Some(s),
            None => self.pending_store_req.try_consume(),
        };
        let mut work_pl2_load = match self.state_held_pl2_load_resp {
            Some(r) => Some(r),
            None => self.pending_pl2_load_resp.try_consume(),
        };
        let mut work_pl2_store = match self.state_held_pl2_store_resp {
            Some(r) => Some(r),
            None => self.pending_pl2_store_resp.try_consume(),
        };
        let mut work_ctrl = match self.state_held_ctrl_cmd {
            Some(c) => Some(c),
            None => self.pending_ctrl_cmd.try_consume(),
        };
        let mut work_probes = self.state_probe_track;
        for pr in self.pending_probe_req.drain() {
            let mut i = 0;
            while i < N_RD {
                if !work_probes[i].valid {
                    work_probes[i] = ProbeEntry {
                        valid: true,
                        tag: pr.tag,
                        index: pure::extract_index(pr.vaddr, NUM_SETS),
                    };
                    break;
                }
                i += 1;
            }
        }

        // §3.1/§3.5 bypass-key table: issue allocates in the work copy,
        // the relay matches the committed snapshot (a response cannot
        // return in its issue cycle, and keys are not reused before
        // their echo returns, §0.3).
        let bypass_snapshot = self.state_bypass;
        let mut work_bypass = self.state_bypass;

        // §3.9 absorb eligibility of this tick's intake store, decided before
        // any reader overlay: rank-1 forwarding applies only to a store that
        // absorbs this cycle. A blocked absorb (full buffer / barrier against
        // a live entry / merge into an ordered entry / same-line CacheCtrl
        // INVAL) holds the store; same-line loads hold with it rather than
        // complete around an older buffered write.
        let mut intake_absorbs = false;
        let mut blocked_absorb_line: Option<u64> = None;
        if let Some(st) = work_store {
            if pure::is_absorbable(&st) {
                let la = pure::line_addr_of(st.phys_addr);
                let mut cam: Option<usize> = None;
                let mut free = false;
                let mut si = 0;
                while si < NUM_SBUF {
                    if self.state_sbuf[si].valid && self.state_sbuf[si].line_addr == la {
                        cam = Some(si);
                    }
                    if !self.state_sbuf[si].valid {
                        free = true;
                    }
                    si += 1;
                }
                let ctrl_inval_same = match work_ctrl {
                    Some(cmd) => {
                        cmd.op == CBO_INVAL && pure::line_addr_of(cmd.line_addr) == la
                    }
                    None => false,
                };
                if ctrl_inval_same {
                    // §3.6: serialize same-line operations. The INVAL (and
                    // its Sbuffer drop) completes first; absorbing in the
                    // same cycle would either be discarded by the drop or
                    // resurrect bytes past the ack, by entry presence.
                    blocked_absorb_line = Some(la);
                } else {
                    match cam {
                        // §3.9: barrier drains the live entry before
                        // acceptance; a later store cannot merge into an
                        // ordered entry. Drain order stays oldest-eligible.
                        Some(eidx) if st.barrier || self.state_sbuf[eidx].ordered => {
                            blocked_absorb_line = Some(la);
                        }
                        Some(_) => intake_absorbs = true,
                        None => {
                            if free {
                                intake_absorbs = true;
                            } else {
                                // Full buffer: hold the alloc until a drain
                                // frees an entry (a merge above still
                                // absorbs, §3.9).
                                blocked_absorb_line = Some(la);
                            }
                        }
                    }
                }
            }
        }
        let intake_store_snap = if intake_absorbs { work_store } else { None };

        // ---- Phase A (§3.4): Refill staging ----
        let refill_opt = self.pending_refill.try_consume();
        let mut refill_victim_way = 0usize;
        let mut refill_evict_line: Option<u64> = None;
        let mut refill_suppress = false;

        if let Some(rf) = refill_opt {
            // §1.12: the push names one aligned line; mask defensively so a
            // stray offset cannot alias tag/index extraction downstream.
            let rf_la = pure::line_addr_of(rf.line_addr);
            let index = pure::extract_index(rf_la, NUM_SETS);
            let tg = pure::extract_tag(rf_la, idx_bits);
            let mut hit_way: Option<usize> = None;
            let mut w = 0;
            while w < ASSOC {
                if self.state_tag_valid[index][w] && self.state_tag_tag[index][w] == tg {
                    if hit_way.is_none() {
                        hit_way = Some(w);
                    } else if inval_count < 2 {
                        // §0.2: at most one valid way per line. A duplicate
                        // (never produced by this block) is invalidated by
                        // the refresh instead of surviving beside it.
                        invals[inval_count] = InvalOp { index, way: w };
                        inval_count = inval_count.wrapping_add(1);
                    }
                }
                w += 1;
            }
            if let Some(mw) = hit_way {
                refill_victim_way = mw;
            } else {
                // §2.2: lowest invalid way first; tree only for a full set.
                let mut vw = pure::plru_walk(self.state_repl_bits[index], a_lvls, ASSOC);
                let mut iw = 0;
                while iw < ASSOC {
                    if !self.state_tag_valid[index][iw] {
                        vw = iw;
                        break;
                    }
                    iw += 1;
                }
                refill_victim_way = vw;
                if self.state_tag_valid[index][vw] {
                    let ev_la = pure::line_addr_from(self.state_tag_tag[index][vw], index, idx_bits);
                    refill_evict_line = Some(ev_la);
                    evict_push[evict_push_count] = ev_la;
                    evict_push_count = evict_push_count.wrapping_add(1);
                }
            }

            // Same-cycle cbo suppression (§6.2 priority 1: INVAL/FLUSH naming staged line wins).
            let st_suppress = match work_store {
                Some(st) => {
                    (st.cbo_type == CBO_INVAL || st.cbo_type == CBO_FLUSH)
                        && pure::line_addr_of(st.phys_addr) == rf_la
                }
                None => false,
            };
            let cmd_suppress = match work_ctrl {
                Some(cmd) => {
                    (cmd.op == CBO_INVAL || cmd.op == CBO_FLUSH)
                        && pure::line_addr_of(cmd.line_addr) == rf_la
                }
                None => false,
            };
            // §3.4: accept only with capacity for a possible departure.
            // Reserve room for same-cycle held maintenance departures too;
            // a suppressed push installs nothing and evicts nothing rather
            // than wrap the departure queue and lose a notice.
            let maint_reserve = (if work_store.is_some() { 1 } else { 0 })
                + (if work_ctrl.is_some() { 1 } else { 0 });
            let room_suppress = refill_evict_line.is_some()
                && self.state_evict_count.wrapping_add(1).wrapping_add(maint_reserve)
                    > L1D_EVICT_Q_DEPTH;
            if st_suppress || cmd_suppress || room_suppress {
                refill_suppress = true;
                if refill_evict_line.is_some() {
                    evict_push_count = 0;
                }
            }
        }

        // ---- Phase B.1: Load classification (§3.1) ----
        let mut li = 0;
        while li < N_RD {
            if let Some(req) = work_loads[li] {
                if req.memory_type == MEM_TYPE_CACHEABLE
                    && (blocked_absorb_line == Some(pure::line_addr_of(req.paddr))
                        || match work_store {
                            Some(st) => {
                                st.cbo_type == CBO_INVAL
                                    && pure::line_addr_of(st.phys_addr)
                                        == pure::line_addr_of(req.paddr)
                            }
                            None => false,
                        }
                        || match work_ctrl {
                            Some(cmd) => {
                                cmd.op == CBO_INVAL
                                    && pure::line_addr_of(cmd.line_addr)
                                        == pure::line_addr_of(req.paddr)
                            }
                            None => false,
                        })
                {
                    // Older same-line store is held before absorption (§3.9);
                    // completing now could return pre-store bytes.
                } else if req.memory_type != MEM_TYPE_CACHEABLE || req.excl {
                    // §1.4/§3.1: NC/IO and exclusive reads bypass arrays and
                    // Sbuffer; the system monitor (via PL2) owns the verdict,
                    // so no local hit may fabricate `exok`. Issue records
                    // the bypass key for the §3.5 relay; a full key table
                    // holds the load instead of losing the classification.
                    let mut bypass_slot: Option<usize> = None;
                    let mut bi = 0;
                    while bi < L1D_BYPASS_DEPTH {
                        if !work_bypass[bi].valid {
                            bypass_slot = Some(bi);
                            break;
                        }
                        bi += 1;
                    }
                    if self.l1d_pl2_load_req.rdy() && bypass_slot.is_some() {
                        self.l1d_pl2_load_req.call(L1DPL2LoadReq {
                            phys_addr: req.paddr,
                            size: req.size,
                            idx: req.idx,
                            is_frag1: req.is_frag1,
                            memory_type: req.memory_type,
                            want_refill: false,
                            cflow_hint: req.cflow_hint,
                            bank_map: req.bank_map,
                            use_bank_map: req.use_bank_map,
                            excl: req.excl,
                        });
                        if let Some(bs) = bypass_slot {
                            work_bypass[bs] = BypassEntry {
                                valid: true,
                                idx: req.idx,
                                is_frag1: req.is_frag1,
                            };
                        }
                        work_loads[li] = None;
                    }
                } else {
                    let la = pure::line_addr_of(req.paddr);
                    // Lookup: staged refill first (P4), then committed arrays.
                    let mut hit = false;
                    let mut hit_array_way: Option<usize> = None;
                    let mut base_line = CACHE_LINE_ZERO;
                    if let Some(rf) = refill_opt {
                        if !refill_suppress && pure::line_addr_of(rf.line_addr) == la {
                            hit = true;
                            base_line = rf.line_data;
                        }
                    }
                    let index = pure::extract_index(req.paddr, NUM_SETS);
                    if !hit {
                        let tg = pure::extract_tag(req.paddr, idx_bits);
                        let mut w = 0;
                        while w < ASSOC {
                            if self.state_tag_valid[index][w] && self.state_tag_tag[index][w] == tg
                            {
                                hit = true;
                                hit_array_way = Some(w);
                                base_line = self.state_data[index][w];
                                break;
                            }
                            w += 1;
                        }
                    }
                    let (fd, fm) = pure::sbuf_fresh(la, &self.state_sbuf, intake_store_snap);
                    let off = pure::byte_offset(req.paddr);
                    let span = if req.use_bank_map {
                        pure::bank_map_mask(&req.bank_map)
                    } else {
                        pure::span_mask(off, req.size as usize)
                    };
                    if hit || (fm & span) == span {
                        if self.state_fifo_count.wrapping_add(fifo_push_count) < RESP_DEPTH {
                            let fresh = pure::overlay_lines(&base_line, &fd, fm);
                            let val = pure::extract_bytes(&fresh, off, req.size as usize);
                            let beat = if req.use_bank_map {
                                pure::extract_beat_bytes(&fresh, &req.bank_map)
                            } else {
                                DCACHE_BEAT_ZERO
                            };
                            fifo_push[fifo_push_count] = RespEntry {
                                chan: CHAN_LOAD,
                                key: req.idx,
                                is_frag1: req.is_frag1,
                                data: val,
                                beat_data: beat,
                                exok: false,
                                hit: false,
                                fault: 0,
                                cflow_hint: req.cflow_hint,
                            };
                            fifo_push_count = fifo_push_count.wrapping_add(1);
                            if let Some(aw) = hit_array_way {
                                if touch_count < N_RD {
                                    touches[touch_count] = TouchOp { index, way: aw };
                                    touch_count = touch_count.wrapping_add(1);
                                }
                            }
                            work_loads[li] = None;
                        }
                    } else if self.l1d_pl2_load_req.rdy() {
                        self.l1d_pl2_load_req.call(L1DPL2LoadReq {
                            phys_addr: req.paddr,
                            size: req.size,
                            idx: req.idx,
                            is_frag1: req.is_frag1,
                            memory_type: req.memory_type,
                            want_refill: true,
                            cflow_hint: req.cflow_hint,
                            bank_map: req.bank_map,
                            use_bank_map: req.use_bank_map,
                            excl: req.excl,
                        });
                        work_loads[li] = None;
                    }
                }
            }
            li += 1;
        }

        // ---- Phase B.2: Store classification (§3.2 — Sbuffer absorb, P1) ----
        if let Some(st) = work_store {
            if st.memory_type != MEM_TYPE_CACHEABLE || st.excl {
                // §3.2: NC/IO and exclusive stores wait for older Sbuffer
                // entries to drain, then take the ordered PL2 path.
                // NC/IO: wait until Sbuffer is empty, then issue scalar beat.
                let mut sbuf_clear = true;
                let mut si = 0;
                while si < NUM_SBUF {
                    if self.state_sbuf[si].valid {
                        sbuf_clear = false;
                        break;
                    }
                    si += 1;
                }
                if sbuf_clear && self.l1d_pl2_store_req.rdy() {
                    self.l1d_pl2_store_req.call(L1DPL2StoreReq {
                        phys_addr: st.phys_addr,
                        size: st.size,
                        // §3.6: an uncached ZERO carries explicit zero data.
                        data: if st.cbo_type == CBO_ZERO { 0 } else { st.data },
                        cbo_type: st.cbo_type,
                        idx: st.idx,
                        is_frag1: st.is_frag1,
                        memory_type: st.memory_type,
                        line_data: CACHE_LINE_ZERO,
                        line_mask: 0,
                        // Spec 1.10: ordered form carries the 1.5
                        // store fields; an uncached ZERO supplies
                        // explicit zero beat bytes (3.6).
                        beat_data: if st.cbo_type == CBO_ZERO {
                            DCACHE_BEAT_ZERO
                        } else {
                            st.beat_data
                        },
                        bank_map: st.bank_map,
                        use_bank_map: st.use_bank_map,
                        excl: st.excl,
                    });
                    store_beat_used = true;
                    work_store = None;
                }
            } else if st.cbo_type == CBO_INVAL
                || st.cbo_type == CBO_CLEAN
                || st.cbo_type == CBO_FLUSH
            {
                let la = pure::line_addr_of(st.phys_addr);
                let mut cam_hit: Option<usize> = None;
                let mut si = 0;
                while si < NUM_SBUF {
                    if self.state_sbuf[si].valid && self.state_sbuf[si].line_addr == la {
                        cam_hit = Some(si);
                        break;
                    }
                    si += 1;
                }
                if st.cbo_type == CBO_INVAL {
                    if self.l1d_pl2_store_req.rdy() {
                        sbuf_drop_idx[0] = cam_hit;
                        // Local invalidation reaction (§3.6).
                        let idx = pure::extract_index(la, NUM_SETS);
                        let tg = pure::extract_tag(la, idx_bits);
                        let mut w = 0;
                        while w < ASSOC {
                            if self.state_tag_valid[idx][w] && self.state_tag_tag[idx][w] == tg {
                                if inval_count < 2 {
                                    invals[inval_count] = InvalOp { index: idx, way: w };
                                    inval_count = inval_count.wrapping_add(1);
                                }
                                // Dedup evict_push
                                let mut dup = false;
                                let mut ei = 0;
                                while ei < evict_push_count {
                                    if evict_push[ei] == la {
                                        dup = true;
                                        break;
                                    }
                                    ei += 1;
                                }
                                if !dup && evict_push_count < L1D_EVICT_STAGE_CAP {
                                    evict_push[evict_push_count] = la;
                                    evict_push_count = evict_push_count.wrapping_add(1);
                                }
                                break;
                            }
                            w += 1;
                        }
                        self.l1d_pl2_store_req.call(L1DPL2StoreReq {
                            phys_addr: st.phys_addr,
                            size: st.size,
                            data: st.data,
                            cbo_type: st.cbo_type,
                            idx: st.idx,
                            is_frag1: st.is_frag1,
                            memory_type: st.memory_type,
                            line_data: CACHE_LINE_ZERO,
                            line_mask: 0,
                            // Spec 1.10: maintenance carries the
                            // 1.5 store fields.
                            beat_data: st.beat_data,
                            bank_map: st.bank_map,
                            use_bank_map: st.use_bank_map,
                            excl: st.excl,
                        });
                        store_beat_used = true;
                        work_store = None;
                    }
                } else {
                    // CLEAN / FLUSH: drain Sbuffer entry first if present.
                    if let Some(eidx) = cam_hit {
                        sbuf_prio_idx = Some(eidx);
                    } else if self.l1d_pl2_store_req.rdy() {
                        if st.cbo_type == CBO_FLUSH {
                            let idx = pure::extract_index(la, NUM_SETS);
                            let tg = pure::extract_tag(la, idx_bits);
                            let mut w = 0;
                            while w < ASSOC {
                                if self.state_tag_valid[idx][w]
                                    && self.state_tag_tag[idx][w] == tg
                                {
                                    if inval_count < 2 {
                                        invals[inval_count] = InvalOp { index: idx, way: w };
                                        inval_count = inval_count.wrapping_add(1);
                                    }
                                    let mut dup = false;
                                    let mut ei = 0;
                                    while ei < evict_push_count {
                                        if evict_push[ei] == la {
                                            dup = true;
                                            break;
                                        }
                                        ei += 1;
                                    }
                                    if !dup && evict_push_count < L1D_EVICT_STAGE_CAP {
                                        evict_push[evict_push_count] = la;
                                        evict_push_count = evict_push_count.wrapping_add(1);
                                    }
                                    break;
                                }
                                w += 1;
                            }
                        }
                        self.l1d_pl2_store_req.call(L1DPL2StoreReq {
                            phys_addr: st.phys_addr,
                            size: st.size,
                            data: st.data,
                            cbo_type: st.cbo_type,
                            idx: st.idx,
                            is_frag1: st.is_frag1,
                            memory_type: st.memory_type,
                            line_data: CACHE_LINE_ZERO,
                            line_mask: 0,
                            // Spec 1.10: maintenance carries the
                            // 1.5 store fields.
                            beat_data: st.beat_data,
                            bank_map: st.bank_map,
                            use_bank_map: st.use_bank_map,
                            excl: st.excl,
                        });
                        store_beat_used = true;
                        work_store = None;
                    }
                }
            } else {
                // NONE / ZERO cacheable data store: absorb + absorb-completion (P1).
                // Blocked absorbs (full/barrier/ordered/INVAL-serialize) hold
                // in `work_store` with no response until eligible (§3.9).
                if intake_absorbs
                    && self.state_fifo_count.wrapping_add(fifo_push_count) < RESP_DEPTH
                {
                    let la = pure::line_addr_of(st.phys_addr);
                    let mut eidx_opt: Option<usize> = None;
                    let mut si = 0;
                    while si < NUM_SBUF {
                        if self.state_sbuf[si].valid && self.state_sbuf[si].line_addr == la {
                            eidx_opt = Some(si);
                            break;
                        }
                        si += 1;
                    }
                    let (eidx, alloc) = match eidx_opt {
                        Some(idx) => (idx, false),
                        None => {
                            let mut ff = 0usize;
                            let mut found = false;
                            let mut k = 0;
                            while k < NUM_SBUF {
                                if !self.state_sbuf[k].valid {
                                    ff = k;
                                    found = true;
                                    break;
                                }
                                k += 1;
                            }
                            assert!(found, "L1DCacheCL: Sbuffer absorb without free entry");
                            (ff, true)
                        }
                    };
                    let (off, sz, sd) = pure::store_effect(&st);
                    let use_bm = st.use_bank_map && !pure::is_zero_block(&st);
                    sbuf_absorb = Some(SbufAbsorb {
                        line_addr: la,
                        entry_idx: eidx,
                        alloc,
                        offset: off,
                        size: sz,
                        data: sd,
                        use_bank_map: use_bm,
                        beat_data: if st.cbo_type == CBO_ZERO {
                            DCACHE_BEAT_ZERO
                        } else {
                            st.beat_data
                        },
                        bank_map: st.bank_map,
                        ordered: st.barrier,
                    });
                    fifo_push[fifo_push_count] = RespEntry {
                        chan: CHAN_STORE,
                        key: st.idx,
                        is_frag1: st.is_frag1,
                        data: 0,
                        beat_data: DCACHE_BEAT_ZERO,
                        exok: false,
                        hit: false,
                        fault: 0,
                        cflow_hint: 0,
                    };
                    fifo_push_count = fifo_push_count.wrapping_add(1);
                    work_store = None;
                }
            }
        }

        // ---- Phase B.3: Two-phase VIPT probe PA leg (§3.3) ----
        for pa in self.pending_probe_pa.drain() {
            let mut matched: Option<usize> = None;
            let mut i = 0;
            while i < N_RD {
                if work_probes[i].valid && work_probes[i].tag == pa.tag {
                    matched = Some(i);
                    break;
                }
                i += 1;
            }
            if let Some(pi) = matched {
                let mut hit = false;
                let mut word = 0u64;
                if pa.memory_type == MEM_TYPE_CACHEABLE {
                    let la = pure::line_addr_of(pa.paddr);
                    let mut a_hit = false;
                    let mut base_line = CACHE_LINE_ZERO;
                    if let Some(rf) = refill_opt {
                        if !refill_suppress && pure::line_addr_of(rf.line_addr) == la {
                            a_hit = true;
                            base_line = rf.line_data;
                        }
                    }
                    if !a_hit {
                        let idx = pure::extract_index(pa.paddr, NUM_SETS);
                        let tg = pure::extract_tag(pa.paddr, idx_bits);
                        let mut w = 0;
                        while w < ASSOC {
                            if self.state_tag_valid[idx][w] && self.state_tag_tag[idx][w] == tg {
                                a_hit = true;
                                base_line = self.state_data[idx][w];
                                break;
                            }
                            w += 1;
                        }
                    }
                    // §1.3/§3.1: `hit` is the verified line lookup only;
                    // Sbuffer coverage alone does not set `hit` and
                    // supplies no probe data. On a verified hit the
                    // legacy data word carries the freshest bytes
                    // (§3.9 overlay over the resident/staged line).
                    if a_hit {
                        let (fd, fm) =
                            pure::sbuf_fresh(la, &self.state_sbuf, intake_store_snap);
                        let fresh = pure::overlay_lines(&base_line, &fd, fm);
                        hit = true;
                        word = pure::extract_word(&fresh, pa.paddr);
                    }
                }
                if self.state_fifo_count.wrapping_add(fifo_push_count) < RESP_DEPTH {
                    fifo_push[fifo_push_count] = RespEntry {
                        chan: CHAN_PROBE,
                        key: pa.tag,
                        is_frag1: false,
                        data: word,
                        beat_data: DCACHE_BEAT_ZERO,
                        exok: false,
                        hit,
                        fault: 0,
                        cflow_hint: 0,
                    };
                    fifo_push_count = fifo_push_count.wrapping_add(1);
                    work_probes[pi].valid = false;
                }
            }
        }

        // ---- Phase B.4: Probe cancellation leg (ADR 0059) ----
        for cc in self.pending_probe_cancel.drain() {
            let mut i = 0;
            while i < N_RD {
                if work_probes[i].valid && work_probes[i].tag == cc.tag {
                    if self.state_fifo_count.wrapping_add(fifo_push_count) < RESP_DEPTH {
                        fifo_push[fifo_push_count] = RespEntry {
                            chan: CHAN_PROBE,
                            key: cc.tag,
                            is_frag1: false,
                            data: 0,
                            beat_data: DCACHE_BEAT_ZERO,
                        exok: false,
                        hit: false,
                            fault: 0,
                            cflow_hint: 0,
                        };
                        fifo_push_count = fifo_push_count.wrapping_add(1);
                        work_probes[i].valid = false;
                    }
                    break;
                }
                i += 1;
            }
        }

        // ---- Phase B.5: PL2 load/store response relay (§3.5) ----
        if let Some(lr) = work_pl2_load {
            if self.state_fifo_count.wrapping_add(fifo_push_count) < RESP_DEPTH {
                // §3.5: the Sbuffer overlay applies to a successful
                // cacheable load. An NC/IO/exclusive response (§3.1
                // bypass class, matched by issued key) relays the
                // system bytes unmodified.
                let mut bypass_at: Option<usize> = None;
                let mut bi = 0;
                while bi < L1D_BYPASS_DEPTH {
                    let be = bypass_snapshot[bi];
                    if be.valid && be.idx == lr.idx && be.is_frag1 == lr.is_frag1 {
                        bypass_at = Some(bi);
                        break;
                    }
                    bi += 1;
                }
                let overlay = lr.fault == 0 && bypass_at.is_none();
                let (fd, fm) =
                    pure::sbuf_fresh(pure::line_addr_of(lr.phys_addr), &self.state_sbuf, intake_store_snap);
                let data = if lr.fault != 0 {
                    0
                } else if overlay {
                    pure::overlay_payload(lr.data, lr.phys_addr, lr.size as usize, &fd, fm)
                } else {
                    lr.data
                };
                let beat_data = if lr.fault != 0 {
                    DCACHE_BEAT_ZERO
                } else if lr.use_bank_map && overlay {
                    pure::overlay_beat_bytes(lr.beat_data, &lr.bank_map, &fd, fm)
                } else if lr.use_bank_map {
                    lr.beat_data
                } else {
                    DCACHE_BEAT_ZERO
                };
                if let Some(bs) = bypass_at {
                    work_bypass[bs].valid = false;
                }
                fifo_push[fifo_push_count] = RespEntry {
                    chan: CHAN_LOAD,
                    key: lr.idx,
                    is_frag1: lr.is_frag1,
                    data,
                    beat_data,
                    exok: lr.exok,
                    hit: false,
                    fault: lr.fault,
                    cflow_hint: lr.cflow_hint,
                };
                fifo_push_count = fifo_push_count.wrapping_add(1);
                work_pl2_load = None;
            }
        }
        if let Some(sr) = work_pl2_store {
            if self.state_fifo_count.wrapping_add(fifo_push_count) < RESP_DEPTH {
                fifo_push[fifo_push_count] = RespEntry {
                    chan: CHAN_STORE,
                    key: sr.idx,
                    is_frag1: sr.is_frag1,
                    data: 0,
                    beat_data: DCACHE_BEAT_ZERO,
                    // Spec 3.5: pass the PL2 exclusive verdict
                    // through unmodified.
                    exok: sr.exok,
                    hit: false,
                    fault: sr.fault,
                    cflow_hint: 0,
                };
                fifo_push_count = fifo_push_count.wrapping_add(1);
                work_pl2_store = None;
            }
        }

        // ---- Phase B.6: CacheCtrl CBO reaction (§3.6 dual trigger) ----
        if let Some(cmd) = work_ctrl {
            let la = pure::line_addr_of(cmd.line_addr);
            let mut cam_hit: Option<usize> = None;
            let mut si = 0;
            while si < NUM_SBUF {
                if self.state_sbuf[si].valid && self.state_sbuf[si].line_addr == la {
                    cam_hit = Some(si);
                    break;
                }
                si += 1;
            }
            if cmd.op == CBO_INVAL {
                if cam_hit.is_some() {
                    sbuf_drop_idx[1] = cam_hit;
                }
                let idx = pure::extract_index(la, NUM_SETS);
                let tg = pure::extract_tag(la, idx_bits);
                let mut w = 0;
                while w < ASSOC {
                    if self.state_tag_valid[idx][w] && self.state_tag_tag[idx][w] == tg {
                        if inval_count < 2 {
                            invals[inval_count] = InvalOp { index: idx, way: w };
                            inval_count = inval_count.wrapping_add(1);
                        }
                        let mut dup = false;
                        let mut ei = 0;
                        while ei < evict_push_count {
                            if evict_push[ei] == la {
                                dup = true;
                                break;
                            }
                            ei += 1;
                        }
                        if !dup && evict_push_count < L1D_EVICT_STAGE_CAP {
                            evict_push[evict_push_count] = la;
                            evict_push_count = evict_push_count.wrapping_add(1);
                        }
                        break;
                    }
                    w += 1;
                }
                if ack_push_count < L1D_ACK_Q_DEPTH {
                    ack_push[ack_push_count] = cmd.tag;
                    ack_push_count = ack_push_count.wrapping_add(1);
                }
                work_ctrl = None;
            } else if let Some(eidx) = cam_hit {
                sbuf_prio_idx = Some(eidx);
            } else {
                if cmd.op == CBO_FLUSH {
                    let idx = pure::extract_index(la, NUM_SETS);
                    let tg = pure::extract_tag(la, idx_bits);
                    let mut w = 0;
                    while w < ASSOC {
                        if self.state_tag_valid[idx][w] && self.state_tag_tag[idx][w] == tg {
                            if inval_count < 2 {
                                invals[inval_count] = InvalOp { index: idx, way: w };
                                inval_count = inval_count.wrapping_add(1);
                            }
                            let mut dup = false;
                            let mut ei = 0;
                            while ei < evict_push_count {
                                if evict_push[ei] == la {
                                    dup = true;
                                    break;
                                }
                                ei += 1;
                            }
                            if !dup && evict_push_count < L1D_EVICT_STAGE_CAP {
                                evict_push[evict_push_count] = la;
                                evict_push_count = evict_push_count.wrapping_add(1);
                            }
                            break;
                        }
                        w += 1;
                    }
                }
                if ack_push_count < L1D_ACK_Q_DEPTH {
                    ack_push[ack_push_count] = cmd.tag;
                    ack_push_count = ack_push_count.wrapping_add(1);
                }
                work_ctrl = None;
            }
        }

        // ---- Phase B2 (§3.9 (b)): Freshest refill commit + one Sbuffer drain write ----
        let refill_commit = match refill_opt {
            Some(rf) if !refill_suppress => {
                let mut base = rf.line_data;
                // Overlay drains from the last 2 cycles (older first, then newer) so a
                // PL2RefillPush already in flight across O3CpuBridgeCL cannot clobber
                // a just-drained Sbuffer line.
                let rf_la = pure::line_addr_of(rf.line_addr);
                // A same-cycle INVAL drop of this line discards unsent bytes;
                // the recent-drain overlay must not resurrect them (§3.6).
                let dropped_here = sbuf_drop_idx.iter().any(|d| match d {
                    Some(di) => self.state_sbuf[*di].line_addr == rf_la,
                    None => false,
                });
                let mut ri = 2usize;
                while ri > 0 {
                    ri = ri.wrapping_sub(1);
                    let rd = self.state_recent_drain[ri];
                    if !dropped_here && rd.valid && rd.line_addr == rf_la {
                        base = pure::overlay_lines(&base, &rd.line_data, rd.line_mask);
                    }
                }
                let (fd, fm) = pure::sbuf_fresh(rf_la, &self.state_sbuf, intake_store_snap);
                Some(RefillCommitOp {
                    line_addr: rf_la,
                    victim_way: refill_victim_way,
                    fresh_data: pure::overlay_lines(&base, &fd, fm),
                })
            }
            _ => None,
        };

        let mut sbuf_drain: Option<DrainOp> = None;
        let mut oldest_idx: Option<usize> = None;
        let mut oldest_stamp = 0u64;
        let mut si = 0;
        while si < NUM_SBUF {
            let e = self.state_sbuf[si];
            if e.valid && (oldest_idx.is_none() || e.stamp < oldest_stamp) {
                oldest_idx = Some(si);
                oldest_stamp = e.stamp;
            }
            si += 1;
        }
        let mut drainable = [false; NUM_SBUF];
        let mut any_drainable = false;
        let mut di = 0;
        while di < NUM_SBUF {
            let e = self.state_sbuf[di];
            let dropped = sbuf_drop_idx[0] == Some(di) || sbuf_drop_idx[1] == Some(di);
            let is_oldest = match oldest_idx {
                Some(o) => o == di,
                None => false,
            };
            if e.valid && !dropped && (!e.ordered || is_oldest) {
                drainable[di] = true;
                any_drainable = true;
            }
            di += 1;
        }
        if any_drainable && !store_beat_used && self.l1d_pl2_store_req.rdy() {
            // §3.9: maintenance prerequisite first, else oldest eligible.
            let mut oldest_eligible = 0usize;
            let mut oldest_eligible_stamp = u64::MAX;
            let mut vi = 0;
            while vi < NUM_SBUF {
                if drainable[vi] && self.state_sbuf[vi].stamp < oldest_eligible_stamp {
                    oldest_eligible = vi;
                    oldest_eligible_stamp = self.state_sbuf[vi].stamp;
                }
                vi += 1;
            }
            let victim = match sbuf_prio_idx {
                Some(p) if drainable[p] => p,
                _ => oldest_eligible,
            };
            let e = self.state_sbuf[victim];
            let mut eff_data = e.line_data;
            let mut eff_mask = e.line_mask;
            if let Some(ab) = sbuf_absorb {
                if ab.entry_idx == victim {
                    if ab.use_bank_map {
                        eff_data = pure::merge_beat_bytes(eff_data, &ab.beat_data, &ab.bank_map);
                        eff_mask |= pure::bank_map_mask(&ab.bank_map);
                    } else {
                        eff_data = pure::merge_bytes(eff_data, ab.offset, ab.size, ab.data);
                        eff_mask |= pure::span_mask(ab.offset, ab.size);
                    }
                }
            }
            self.l1d_pl2_store_req.call(L1DPL2StoreReq {
                phys_addr: e.line_addr,
                size: CACHE_BLK_SIZE as u8,
                data: 0,
                cbo_type: CBO_NONE,
                idx: 0,
                is_frag1: false,
                memory_type: MEM_TYPE_CACHEABLE,
                line_data: eff_data,
                line_mask: eff_mask,
                // Spec 1.10 drain form: no ordered fields.
                beat_data: DCACHE_BEAT_ZERO,
                bank_map: DCACHE_BANK_MAP_EMPTY,
                use_bank_map: false,
                excl: false,
            });
            let idx = pure::extract_index(e.line_addr, NUM_SETS);
            let tg = pure::extract_tag(e.line_addr, idx_bits);
            let mut mi: Option<usize> = None;
            let mut mw = 0usize;
            let mut w = 0;
            while w < ASSOC {
                if self.state_tag_valid[idx][w] && self.state_tag_tag[idx][w] == tg {
                    mi = Some(idx);
                    mw = w;
                    break;
                }
                w += 1;
            }
            sbuf_drain = Some(DrainOp {
                entry_idx: victim,
                merge_index: mi,
                merge_way: mw,
                line_data: eff_data,
                line_mask: eff_mask,
            });
        }

        // ---- Phase C (§2.5/§2.6): Drain committed notifications & response FIFO ----
        let mut ack_pop_count = 0usize;
        if self.state_ack_count > 0 && self.cache_ctrl_ack.rdy() {
            self.cache_ctrl_ack.call(CacheCtrlAck {
                tag: self.state_ack_data[self.state_ack_head],
            });
            ack_pop_count = 1;
        }

        let mut evict_pop_count = 0usize;
        if self.state_evict_count > 0 && self.evict_notify.rdy() {
            self.evict_notify.call(EvictNotify {
                line_addr: self.state_evict_data[self.state_evict_head],
            });
            evict_pop_count = 1;
        }

        let mut fifo_pop_count = 0usize;
        let mut n_store = 0usize;
        let mut n_probe = 0usize;
        let mut k = 0;
        while k < self.state_fifo_count {
            let e = self.state_fifo_data[self.state_fifo_head.wrapping_add(k) % RESP_DEPTH];
            if e.chan == CHAN_PROBE {
                if n_probe >= 1 || !self.lsq_dcache_va_probe_resp.rdy() {
                    break;
                }
                self.lsq_dcache_va_probe_resp.call(VAProbeResp {
                    tag: e.key,
                    hit: e.hit,
                    data: e.data,
                });
                n_probe = n_probe.wrapping_add(1);
            } else if e.chan == CHAN_LOAD {
                if !self.lsq_dcache_load_resp.rdy() {
                    break;
                }
                self.lsq_dcache_load_resp.call(LoadDCacheResp {
                    idx: e.key,
                    is_frag1: e.is_frag1,
                    data: e.data,
                    fault: e.fault,
                    cflow_hint: e.cflow_hint,
                    beat_data: e.beat_data,
                    exok: e.exok,
                });
            } else {
                if n_store >= 1 || !self.lsq_dcache_store_resp.rdy() {
                    break;
                }
                self.lsq_dcache_store_resp.call(StoreDCacheResp {
                    idx: e.key,
                    is_frag1: e.is_frag1,
                    fault: e.fault,
                    exok: e.exok,
                });
                n_store = n_store.wrapping_add(1);
            }
            fifo_pop_count = fifo_pop_count.wrapping_add(1);
            k += 1;
        }

        self.next_step.set(L1DStepDelta {
            fifo_pop_count,
            fifo_push_count,
            fifo_push,
            evict_pop_count,
            evict_push_count,
            evict_push,
            ack_pop_count,
            ack_push_count,
            ack_push,
            inval_count,
            invals,
            sbuf_absorb,
            sbuf_drop_idx,
            sbuf_drain,
            touch_count,
            touches,
            refill_commit,
            next_held_load: work_loads,
            next_held_store: work_store,
            next_held_pl2_load_resp: work_pl2_load,
            next_held_pl2_store_resp: work_pl2_store,
            next_held_ctrl_cmd: work_ctrl,
            next_probe_track: work_probes,
            next_bypass: work_bypass,
        });
    }

    #[commit]
    pub fn commit(&mut self) {
        let idx_bits = self.index_bits;
        let a_lvls = self.assoc_levels;
        let s_lvls = self.sbuf_levels;

        if let Some(d) = self.next_step.try_consume() {
            // 1. Response FIFO pops then pushes.
            if d.fifo_pop_count > 0 {
                self.state_fifo_head =
                    self.state_fifo_head.wrapping_add(d.fifo_pop_count) % RESP_DEPTH;
                self.state_fifo_count = self.state_fifo_count.wrapping_sub(d.fifo_pop_count);
            }
            let mut fi = 0;
            while fi < d.fifo_push_count {
                let dst = self.state_fifo_head.wrapping_add(self.state_fifo_count) % RESP_DEPTH;
                self.state_fifo_data[dst] = d.fifo_push[fi];
                self.state_fifo_count = self.state_fifo_count.wrapping_add(1);
                fi += 1;
            }

            // 2. Evict & Ack notification queues.
            if d.evict_pop_count > 0 {
                self.state_evict_head =
                    self.state_evict_head.wrapping_add(d.evict_pop_count) % L1D_EVICT_Q_DEPTH;
                self.state_evict_count = self.state_evict_count.wrapping_sub(d.evict_pop_count);
            }
            let mut ei = 0;
            while ei < d.evict_push_count {
                let dst =
                    self.state_evict_head.wrapping_add(self.state_evict_count) % L1D_EVICT_Q_DEPTH;
                self.state_evict_data[dst] = d.evict_push[ei];
                self.state_evict_count = self.state_evict_count.wrapping_add(1);
                ei += 1;
            }

            if d.ack_pop_count > 0 {
                self.state_ack_head =
                    self.state_ack_head.wrapping_add(d.ack_pop_count) % L1D_ACK_Q_DEPTH;
                self.state_ack_count = self.state_ack_count.wrapping_sub(d.ack_pop_count);
            }
            let mut ai = 0;
            while ai < d.ack_push_count {
                let dst =
                    self.state_ack_head.wrapping_add(self.state_ack_count) % L1D_ACK_Q_DEPTH;
                self.state_ack_data[dst] = d.ack_push[ai];
                self.state_ack_count = self.state_ack_count.wrapping_add(1);
                ai += 1;
            }

            // 3. CBO invalidations (before refill commit).
            let mut ii = 0;
            while ii < d.inval_count {
                let iv = d.invals[ii];
                self.state_tag_valid[iv.index][iv.way] = false;
                ii += 1;
            }

            // 4. Sbuffer commit: absorb, INVAL drop, drain free + local masked merge.
            if let Some(ab) = d.sbuf_absorb {
                let idx = ab.entry_idx;
                if ab.alloc {
                    self.state_sbuf[idx] = SbufEntry {
                        valid: true,
                        line_addr: ab.line_addr,
                        line_data: CACHE_LINE_ZERO,
                        line_mask: 0,
                        ordered: ab.ordered,
                        stamp: self.state_sbuf_stamp,
                    };
                    self.state_sbuf_stamp = self.state_sbuf_stamp.wrapping_add(1);
                }
                if ab.use_bank_map {
                    self.state_sbuf[idx].line_data = pure::merge_beat_bytes(
                        self.state_sbuf[idx].line_data,
                        &ab.beat_data,
                        &ab.bank_map,
                    );
                    self.state_sbuf[idx].line_mask |= pure::bank_map_mask(&ab.bank_map);
                } else {
                    self.state_sbuf[idx].line_data = pure::merge_bytes(
                        self.state_sbuf[idx].line_data,
                        ab.offset,
                        ab.size,
                        ab.data,
                    );
                    self.state_sbuf[idx].line_mask |= pure::span_mask(ab.offset, ab.size);
                }
                self.state_sbuf[idx].ordered = self.state_sbuf[idx].ordered || ab.ordered;
                self.state_sbuf_sel = pure::plru_touch_bits(self.state_sbuf_sel, idx, s_lvls);
            }
            let mut drop_lines = [None, None];
            let mut ddi = 0;
            while ddi < 2 {
                if let Some(drop_i) = d.sbuf_drop_idx[ddi] {
                    drop_lines[ddi] = Some(self.state_sbuf[drop_i].line_addr);
                    self.state_sbuf[drop_i].valid = false;
                }
                ddi += 1;
            }
            // Advance 2-cycle recent-drain overlay shift register. An INVAL
            // drop also retires the overlay for its line (§3.6 discard).
            self.state_recent_drain[1] = self.state_recent_drain[0];
            self.state_recent_drain[0] = SBUF_ENTRY_EMPTY;
            let mut rdi = 0;
            while rdi < 2 {
                if self.state_recent_drain[rdi].valid
                    && drop_lines.contains(&Some(self.state_recent_drain[rdi].line_addr))
                {
                    self.state_recent_drain[rdi] = SBUF_ENTRY_EMPTY;
                }
                rdi += 1;
            }
            if let Some(dr) = d.sbuf_drain {
                let dr_la = self.state_sbuf[dr.entry_idx].line_addr;
                self.state_recent_drain[0] = SbufEntry {
                    valid: true,
                    line_addr: dr_la,
                    line_data: dr.line_data,
                    line_mask: dr.line_mask,
                    ordered: false,
                    stamp: 0,
                };
                self.state_sbuf[dr.entry_idx].valid = false;
                if let Some(mi) = dr.merge_index {
                    if self.state_tag_valid[mi][dr.merge_way] {
                        self.state_data[mi][dr.merge_way] = pure::overlay_lines(
                            &self.state_data[mi][dr.merge_way],
                            &dr.line_data,
                            dr.line_mask,
                        );
                    }
                }
            }

            // 5. PLRU touches (load PA array hits).
            let mut ti = 0;
            while ti < d.touch_count {
                let t = d.touches[ti];
                self.state_repl_bits[t.index] =
                    pure::plru_touch_bits(self.state_repl_bits[t.index], t.way, a_lvls);
                ti += 1;
            }

            // 6. Refill commit (with freshest-view Sbuffer overlay).
            if let Some(rc) = d.refill_commit {
                let index = pure::extract_index(rc.line_addr, NUM_SETS);
                let tg = pure::extract_tag(rc.line_addr, idx_bits);
                let way = rc.victim_way;
                self.state_tag_tag[index][way] = tg;
                self.state_tag_valid[index][way] = true;
                self.state_data[index][way] = rc.fresh_data;
                self.state_repl_bits[index] =
                    pure::plru_touch_bits(self.state_repl_bits[index], way, a_lvls);
            }

            // 7. Held requests & probe track.
            self.state_held_load = d.next_held_load;
            self.state_held_store = d.next_held_store;
            self.state_held_pl2_load_resp = d.next_held_pl2_load_resp;
            self.state_held_pl2_store_resp = d.next_held_pl2_store_resp;
            self.state_held_ctrl_cmd = d.next_held_ctrl_cmd;
            self.state_probe_track = d.next_probe_track;
            self.state_bypass = d.next_bypass;
        }
    }
}
