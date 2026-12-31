//! Trace payload arrays and 4-row per-thread trace buffer (TraceCache §§2.2, 3.1, 3.3).
//!
//! Phase 1M standalone hardware block (`TraceBufferCL`):
//! - Payload storage: `ENTRIES` entries × 2 independently readable 896-bit banks
//!   (`WIDTH = 8` × 112-bit `TraceTemplate` per bank) with per-entry version and
//!   per-bank valid counts.
//! - One cycle reads up to two banks of one selected entry (bank 0, bank 1, or both).
//!   A delayed second-bank read requires an exact live `entry_version` match.
//! - Per-thread 4-row trace buffer (`ROWS = 4`): reserves one row per requested
//!   bank before access, charges all pending reads, returns credits on a later cycle,
//!   and releases cancelled reservations exactly once.
//! - Head + successor drain: presents up to `WIDTH` contiguous validated templates
//!   across at most two rows (a third row waits); stops at the first unvalidated
//!   position; partial acceptance advances only accepted positions; suffix cancel
//!   trims only unaccepted/invalidated positions without credit loss.

use crate::cl::params::{MAX_THREADS, RENAME_WIDTH, TRACE_BUFFER_ROWS, TRACE_ENTRIES};
use crate::cl::types::{FtToken, TraceTemplate, FT_TOKEN_EMPTY, TRACE_TEMPLATE_EMPTY};
use ratchet::{cl_component, cl_impl, probe, Bits, ClTrace, Pending, PendingBatch, ProbeState};

/// Packed 896-bit trace bank (`W` × 112-bit templates, stored as `u128` words).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct TracePayloadBank<const W: usize = RENAME_WIDTH> {
    pub count: u8,
    pub packed: [u128; W],
}

pub const TRACE_PAYLOAD_BANK_EMPTY: TracePayloadBank<RENAME_WIDTH> = TracePayloadBank {
    count: 0,
    packed: [0; RENAME_WIDTH],
};

/// One payload entry: two independently readable banks + live version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct TracePayloadEntry<const W: usize = RENAME_WIDTH> {
    pub valid: bool,
    pub version: u8,
    pub banks: [TracePayloadBank<W>; 2],
}

pub const TRACE_PAYLOAD_ENTRY_EMPTY: TracePayloadEntry<RENAME_WIDTH> = TracePayloadEntry {
    valid: false,
    version: 0,
    banks: [TRACE_PAYLOAD_BANK_EMPTY; 2],
};

/// Install/write payload for a directory entry (called after victim invalidation).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PayloadInstallReq<const W: usize = RENAME_WIDTH> {
    pub entry_idx: usize,
    pub version: u8,
    pub bank0_count: u8,
    pub bank0: [TraceTemplate; W],
    pub bank1_count: u8,
    pub bank1: [TraceTemplate; W],
}

pub const PAYLOAD_INSTALL_REQ_EMPTY: PayloadInstallReq<RENAME_WIDTH> = PayloadInstallReq {
    entry_idx: 0,
    version: 0,
    bank0_count: 0,
    bank0: [TRACE_TEMPLATE_EMPTY; RENAME_WIDTH],
    bank1_count: 0,
    bank1: [TRACE_TEMPLATE_EMPTY; RENAME_WIDTH],
};

/// Reserve `banks` (1 or 2) trace buffer rows before launching a payload read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TraceBufReserveReq {
    pub tid: usize,
    pub rows: usize,
}

/// Cancel a pending read reservation (releases credit once).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TraceBufCancelReserveReq {
    pub tid: usize,
    pub rows: usize,
}

/// Payload read request into reserved trace buffer row(s).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PayloadReadReq {
    pub tid: usize,
    pub entry_idx: usize,
    pub expected_version: u8,
    pub read_bank0: bool,
    pub read_bank1: bool,
    pub ft_token: FtToken,
    pub validated_bank0: u8,
    pub validated_bank1: u8,
}

/// Synchronous payload read status (reports version mismatch without writing rows).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PayloadReadStatus {
    pub accepted: bool,
    pub version_mismatch: bool,
    pub rows_written: usize,
}

/// One row in the 4-row per-thread trace buffer (TraceCache §3.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct TraceBufferRow<const W: usize = RENAME_WIDTH> {
    pub valid: bool,
    pub entry_idx: u16,
    pub version: u8,
    pub bank_id: u8,
    pub count: u8,
    pub validated_prefix: u8,
    pub drain_offset: u8,
    pub ft_token: FtToken,
    pub templates: [TraceTemplate; W],
}

pub const TRACE_BUFFER_ROW_EMPTY: TraceBufferRow<RENAME_WIDTH> = TraceBufferRow {
    valid: false,
    entry_idx: 0,
    version: 0,
    bank_id: 0,
    count: 0,
    validated_prefix: 0,
    drain_offset: 0,
    ft_token: FT_TOKEN_EMPTY,
    templates: [TRACE_TEMPLATE_EMPTY; RENAME_WIDTH],
};

/// Drain view presented to Decode from head + successor row (at most `W` templates).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct TraceDrainView<const W: usize = RENAME_WIDTH> {
    pub count: usize,
    pub templates: [TraceTemplate; W],
    pub from_second_row_count: usize,
}

/// Advance accepted drain prefix (partial or full acceptance).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TraceDrainAcceptReq {
    pub tid: usize,
    pub count: usize,
}

/// Update validated prefix on an occupied row (0 = head, 1 = head+1, ...).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TraceValidateRowReq {
    pub tid: usize,
    pub row_rel: usize,
    pub validated_prefix: u8,
}

/// Invalidate/cancel suffix starting at `keep_rows` occupied rows (and optionally trim tail row).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TraceBufCancelSuffixReq {
    pub tid: usize,
    pub keep_rows: usize,
    pub trim_tail_count: Option<u8>,
}

#[ratchet::cl_pure]
pub mod pure {
    use super::{TraceBufferRow, TraceDrainView};
    use crate::cl::types::{TraceTemplate, TRACE_TEMPLATE_EMPTY};

    pub fn pack_template_112(t: TraceTemplate) -> u128 {
        let mut bits: u128 = t.inst as u128;
        let mut shift: u32 = 32;
        let mut si = 0usize;
        while si < 4 {
            let op = t.srcs[si];
            let code = (((op.class & 0x3) as u128).wrapping_shl(5)) | ((op.index & 0x1F) as u128);
            bits |= code.wrapping_shl(shift);
            shift = shift.wrapping_add(7);
            si = si.wrapping_add(1);
        }
        let mut di = 0usize;
        while di < 2 {
            let op = t.dests[di];
            let code = (((op.class & 0x3) as u128).wrapping_shl(5)) | ((op.index & 0x1F) as u128);
            bits |= code.wrapping_shl(shift);
            shift = shift.wrapping_add(7);
            di = di.wrapping_add(1);
        }
        bits |= ((t.op_class & 0x1F) as u128).wrapping_shl(shift);
        shift = shift.wrapping_add(5);
        bits |= ((t.category & 0x3F) as u128).wrapping_shl(shift);
        shift = shift.wrapping_add(6);
        bits |= ((t.special_class & 0x0F) as u128).wrapping_shl(shift);
        shift = shift.wrapping_add(4);
        bits |= ((t.ft_ordinal & 0x03) as u128).wrapping_shl(shift);
        shift = shift.wrapping_add(2);
        bits |= ((t.halfword_offset & 0x0F) as u128).wrapping_shl(shift);
        shift = shift.wrapping_add(4);
        bits |= (t.is_32bit as u128).wrapping_shl(shift);
        shift = shift.wrapping_add(1);
        bits |= ((t.src_count & 0x07) as u128).wrapping_shl(shift);
        shift = shift.wrapping_add(3);
        bits |= ((t.dest_count & 0x03) as u128).wrapping_shl(shift);
        shift = shift.wrapping_add(2);
        bits |= ((t.controls & 0x07FF) as u128).wrapping_shl(shift);
        bits
    }

    pub fn unpack_template_112(bits: u128) -> TraceTemplate {
        let mut out = TRACE_TEMPLATE_EMPTY;
        out.inst = (bits & 0xFFFF_FFFF) as u32;
        let mut shift: u32 = 32;
        let mut si = 0usize;
        while si < 4 {
            let code = (bits.wrapping_shr(shift) & 0x7F) as u8;
            out.srcs[si].class = (code.wrapping_shr(5)) & 0x3;
            out.srcs[si].index = code & 0x1F;
            shift = shift.wrapping_add(7);
            si = si.wrapping_add(1);
        }
        let mut di = 0usize;
        while di < 2 {
            let code = (bits.wrapping_shr(shift) & 0x7F) as u8;
            out.dests[di].class = (code.wrapping_shr(5)) & 0x3;
            out.dests[di].index = code & 0x1F;
            shift = shift.wrapping_add(7);
            di = di.wrapping_add(1);
        }
        out.op_class = (bits.wrapping_shr(shift) & 0x1F) as u8;
        shift = shift.wrapping_add(5);
        out.category = (bits.wrapping_shr(shift) & 0x3F) as u8;
        shift = shift.wrapping_add(6);
        out.special_class = (bits.wrapping_shr(shift) & 0x0F) as u8;
        shift = shift.wrapping_add(4);
        out.ft_ordinal = (bits.wrapping_shr(shift) & 0x03) as u8;
        shift = shift.wrapping_add(2);
        out.halfword_offset = (bits.wrapping_shr(shift) & 0x0F) as u8;
        shift = shift.wrapping_add(4);
        out.is_32bit = (bits.wrapping_shr(shift) & 0x1) != 0;
        shift = shift.wrapping_add(1);
        out.src_count = (bits.wrapping_shr(shift) & 0x07) as u8;
        shift = shift.wrapping_add(3);
        out.dest_count = (bits.wrapping_shr(shift) & 0x03) as u8;
        shift = shift.wrapping_add(2);
        out.controls = (bits.wrapping_shr(shift) & 0x07FF) as u16;
        out
    }

    pub fn pack_bank<const W: usize>(tpls: &[TraceTemplate; W]) -> [u128; W] {
        let mut out = [0u128; W];
        let mut i = 0usize;
        while i < W {
            out[i] = pack_template_112(tpls[i]);
            i = i.wrapping_add(1);
        }
        out
    }

    pub fn unpack_bank<const W: usize>(packed: &[u128; W]) -> [TraceTemplate; W] {
        let mut out = [TRACE_TEMPLATE_EMPTY; W];
        let mut i = 0usize;
        while i < W {
            out[i] = unpack_template_112(packed[i]);
            i = i.wrapping_add(1);
        }
        out
    }

    /// Build drain view from head row and at most one successor row (third row waits).
    use ratchet::Bits;

    pub fn reconstruct_entry_window<const W: usize>(
        e: &super::TracePayloadEntry<W>,
        start_pc: u64,
    ) -> ratchet::Bits<512> {
        let mut out = Bits::<512>::ZERO;
        let mut granule = ((start_pc & 31) >> 1) as usize;
        let mut bi = 0usize;
        while bi < 2 {
            let cnt = e.banks[bi].count as usize;
            let lim = if cnt < W { cnt } else { W };
            let mut k = 0usize;
            while k < lim && granule < 16 {
                let tpl = unpack_template_112(e.banks[bi].packed[k]);
                let lo = (tpl.inst & 0xFFFF) as u64;
                let mut v0 = Bits::<512>::from_u64(lo);
                v0 = v0 << (granule * 16);
                out = out | v0;
                granule = granule.wrapping_add(1);
                if tpl.is_32bit && granule < 16 {
                    let hi = ((tpl.inst >> 16) & 0xFFFF) as u64;
                    let mut v1 = Bits::<512>::from_u64(hi);
                    v1 = v1 << (granule * 16);
                    out = out | v1;
                    granule = granule.wrapping_add(1);
                }
                k = k.wrapping_add(1);
            }
            bi = bi.wrapping_add(1);
        }
        out
    }

    pub fn drain_view<const ROWS: usize, const W: usize>(
        rows: &[TraceBufferRow<W>; ROWS],
        head: usize,
        occupied: usize,
    ) -> TraceDrainView<W> {
        let mut out = TraceDrainView {
            count: 0,
            templates: [TRACE_TEMPLATE_EMPTY; W],
            from_second_row_count: 0,
        };
        if occupied == 0 {
            return out;
        }
        // Row 0 (head)
        let r0 = rows[head % ROWS];
        let lim0 = if r0.validated_prefix < r0.count {
            r0.validated_prefix
        } else {
            r0.count
        };
        let mut off0 = r0.drain_offset;
        while off0 < lim0 && out.count < W {
            out.templates[out.count] = r0.templates[off0 as usize];
            out.count = out.count.wrapping_add(1);
            off0 = off0.wrapping_add(1);
        }
        // Only pull from row 1 if row 0 is completely validated and drained to its count.
        let r0_exhausted = off0 >= r0.count && r0.validated_prefix >= r0.count;
        if r0_exhausted && occupied >= 2 && out.count < W {
            let r1 = rows[(head.wrapping_add(1)) % ROWS];
            let lim1 = if r1.validated_prefix < r1.count {
                r1.validated_prefix
            } else {
                r1.count
            };
            let mut off1 = r1.drain_offset;
            while off1 < lim1 && out.count < W {
                out.templates[out.count] = r1.templates[off1 as usize];
                out.count = out.count.wrapping_add(1);
                out.from_second_row_count = out.from_second_row_count.wrapping_add(1);
                off1 = off1.wrapping_add(1);
            }
        }
        out
    }
}

#[cl_component]
pub struct TraceBufferCL<
    const ENTRIES: usize = TRACE_ENTRIES,
    const ROWS: usize = TRACE_BUFFER_ROWS,
    const NUM_THREADS: usize = MAX_THREADS,
> {
    /// Two-bank 896-bit payload SRAM arrays.
    #[state(default = [TRACE_PAYLOAD_ENTRY_EMPTY; ENTRIES])]
    pub payload: [TracePayloadEntry<RENAME_WIDTH>; ENTRIES],

    /// Per-thread 4-row trace buffer ring.
    #[state(default = [[TRACE_BUFFER_ROW_EMPTY; ROWS]; NUM_THREADS])]
    pub rows: [[TraceBufferRow<RENAME_WIDTH>; ROWS]; NUM_THREADS],
    #[state(default = [0; NUM_THREADS])]
    pub head: [usize; NUM_THREADS],
    #[state(default = [0; NUM_THREADS])]
    pub occupied: [usize; NUM_THREADS],

    /// Row credit conservation: `free_rows + reserved_rows + occupied + pending_return == ROWS`.
    #[state(default = [ROWS; NUM_THREADS])]
    pub free_rows: [usize; NUM_THREADS],
    #[state(default = [0; NUM_THREADS])]
    pub reserved_rows: [usize; NUM_THREADS],
    /// Returned credits become available on the next cycle (TraceCache §3.3).
    #[state(default = [0; NUM_THREADS])]
    pub pending_return: [usize; NUM_THREADS],

    #[probe(state, layer = "perf", default = 0)]
    pub perf_bank_reads: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_version_mismatches: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_drained_templates: ProbeState<u64>,

    #[pending(vis = bypass)]
    pending_install: Pending<PayloadInstallReq<RENAME_WIDTH>>,
    #[pending(vis = bypass)]
    pending_invalidate_entry: Pending<usize>,
    #[pending(vis = bypass)]
    pending_reserve: PendingBatch<TraceBufReserveReq, 2>,
    #[pending(vis = bypass)]
    pending_cancel_reserve: PendingBatch<TraceBufCancelReserveReq, 2>,
    #[pending(vis = bypass)]
    pending_read: Pending<PayloadReadReq>,
    #[pending(vis = bypass)]
    pending_validate: PendingBatch<TraceValidateRowReq, 2>,
    #[pending(vis = bypass)]
    pending_accept: Pending<TraceDrainAcceptReq>,
    #[pending(vis = bypass)]
    pending_cancel_suffix: PendingBatch<TraceBufCancelSuffixReq, 2>,
}

impl<const ENTRIES: usize, const ROWS: usize, const NUM_THREADS: usize>
    TraceBufferCL<ENTRIES, ROWS, NUM_THREADS>
{
    pub fn construct() -> Self {
        assert!(ENTRIES >= 1 && ROWS >= 2);
        assert!(NUM_THREADS >= 1 && NUM_THREADS.is_power_of_two());
        Self::cl_new()
    }
}

#[cl_impl]
impl<const ENTRIES: usize, const ROWS: usize, const NUM_THREADS: usize>
    TraceBufferCL<ENTRIES, ROWS, NUM_THREADS>
{
    /// Peek current validated drain view (head + successor, <= RENAME_WIDTH).
    #[callee(vis = bypass)]
    pub fn peek_drain(&mut self, tid: usize) -> TraceDrainView<RENAME_WIDTH> {
        let t = tid % NUM_THREADS;
        pure::drain_view::<ROWS, RENAME_WIDTH>(&self.rows[t], self.head[t], self.occupied[t])
    }

    /// Check whether a payload read's entry version is currently live.
    #[callee(vis = bypass)]
    pub fn check_read_version(&mut self, entry_idx: usize, expected_version: u8) -> bool {
        if entry_idx >= ENTRIES {
            return false;
        }
        let e = self.payload[entry_idx];
        e.valid && e.version == expected_version
    }

    /// Reconstruct 32-byte parcel window from stored templates for live `FetchCL` check-only hit (C13c).
    #[callee]
    pub fn read_entry_window(&self, key: (usize, u64)) -> ratchet::Bits<512> {
        let (entry_idx, start_pc) = key;
        if entry_idx >= ENTRIES || !self.payload[entry_idx].valid {
            return Bits::<512>::ZERO;
        }
        pure::reconstruct_entry_window(&self.payload[entry_idx], start_pc)
    }

    #[callee(vis = bypass)]
    pub fn install_payload(&mut self, req: PayloadInstallReq<RENAME_WIDTH>) {
        self.pending_install.set(req);
    }

    #[callee(vis = bypass)]
    pub fn invalidate_payload(&mut self, entry_idx: usize) {
        self.pending_invalidate_entry.set(entry_idx);
    }

    #[callee(vis = bypass)]
    pub fn reserve_rows(&mut self, req: TraceBufReserveReq) {
        self.pending_reserve.push(req);
    }

    #[callee(vis = bypass)]
    pub fn cancel_reserve(&mut self, req: TraceBufCancelReserveReq) {
        self.pending_cancel_reserve.push(req);
    }

    #[callee(vis = bypass)]
    pub fn read_payload(&mut self, req: PayloadReadReq) {
        self.pending_read.set(req);
    }

    #[callee(vis = bypass)]
    pub fn validate_row(&mut self, req: TraceValidateRowReq) {
        self.pending_validate.push(req);
    }

    #[callee(vis = bypass)]
    pub fn accept_drain(&mut self, req: TraceDrainAcceptReq) {
        self.pending_accept.set(req);
    }

    #[callee(vis = bypass)]
    pub fn cancel_suffix(&mut self, req: TraceBufCancelSuffixReq) {
        self.pending_cancel_suffix.push(req);
    }

    #[commit]
    pub fn apply(&mut self) {
        // 0. Return previous cycle's released row credits now.
        let mut t = 0usize;
        while t < NUM_THREADS {
            let ret = self.pending_return[t];
            self.free_rows[t] = self.free_rows[t].wrapping_add(ret);
            self.pending_return[t] = 0;
            t = t.wrapping_add(1);
        }

        // 1. Invalidate victim payload entry if requested (always wins over install).
        let inv_entry = self.pending_invalidate_entry.try_consume();
        if let Some(ei) = inv_entry {
            if ei < ENTRIES {
                self.payload[ei].valid = false;
            }
        }

        // 2. Install payload entry (2 banks × 896 bits).
        if let Some(inst) = self.pending_install.try_consume() {
            if inst.entry_idx < ENTRIES && Some(inst.entry_idx) != inv_entry {
                self.payload[inst.entry_idx] = TracePayloadEntry {
                    valid: true,
                    version: inst.version,
                    banks: [
                        TracePayloadBank {
                            count: inst.bank0_count,
                            packed: pure::pack_bank(&inst.bank0),
                        },
                        TracePayloadBank {
                            count: inst.bank1_count,
                            packed: pure::pack_bank(&inst.bank1),
                        },
                    ],
                };
            }
        }

        // 3. Cancel suffix (invalidates affected trailing rows/positions; returns credits next cycle).
        let mut cancelled_tid = [false; NUM_THREADS];
        for cs in self.pending_cancel_suffix.drain() {
            let tid = cs.tid % NUM_THREADS;
            cancelled_tid[tid] = true;
            let keep = if cs.keep_rows < self.occupied[tid] {
                cs.keep_rows
            } else {
                self.occupied[tid]
            };
            let dropped = self.occupied[tid].wrapping_sub(keep);
            let mut d = 0usize;
            while d < dropped {
                let pos = (self.head[tid].wrapping_add(keep).wrapping_add(d)) % ROWS;
                self.rows[tid][pos] = TRACE_BUFFER_ROW_EMPTY;
                d = d.wrapping_add(1);
            }
            self.occupied[tid] = keep;
            self.pending_return[tid] = self.pending_return[tid].wrapping_add(dropped);
            if let Some(trim) = cs.trim_tail_count {
                if keep > 0 {
                    let tail_pos = (self.head[tid].wrapping_add(keep.wrapping_sub(1))) % ROWS;
                    if trim < self.rows[tid][tail_pos].count {
                        self.rows[tid][tail_pos].count = trim;
                    }
                    if trim < self.rows[tid][tail_pos].validated_prefix {
                        self.rows[tid][tail_pos].validated_prefix = trim;
                    }
                }
            }
        }

        // 4. Cancel pending reservations (returns credit next cycle, once).
        for cr in self.pending_cancel_reserve.drain() {
            let tid = cr.tid % NUM_THREADS;
            let c = if cr.rows < self.reserved_rows[tid] {
                cr.rows
            } else {
                self.reserved_rows[tid]
            };
            self.reserved_rows[tid] = self.reserved_rows[tid].wrapping_sub(c);
            self.pending_return[tid] = self.pending_return[tid].wrapping_add(c);
        }

        // 5. Apply row validation updates.
        for vr in self.pending_validate.drain() {
            let tid = vr.tid % NUM_THREADS;
            if !cancelled_tid[tid] && vr.row_rel < self.occupied[tid] {
                let pos = (self.head[tid].wrapping_add(vr.row_rel)) % ROWS;
                let max_c = self.rows[tid][pos].count;
                self.rows[tid][pos].validated_prefix =
                    if vr.validated_prefix < max_c { vr.validated_prefix } else { max_c };
            }
        }

        // 6. Accept drained prefix from head (and successor row if head exhausted).
        if let Some(acc) = self.pending_accept.try_consume() {
            let tid = acc.tid % NUM_THREADS;
            if !cancelled_tid[tid] && acc.count > 0 && self.occupied[tid] > 0 {
                let mut rem = acc.count;
                let mut drained = 0usize;
                let mut rows_checked = 0usize;
                while rem > 0 && self.occupied[tid] > 0 && rows_checked < 2 {
                    let h = self.head[tid];
                    let lim = if self.rows[tid][h].validated_prefix < self.rows[tid][h].count {
                        self.rows[tid][h].validated_prefix
                    } else {
                        self.rows[tid][h].count
                    };
                    let avail = (lim.saturating_sub(self.rows[tid][h].drain_offset)) as usize;
                    if avail == 0 {
                        break;
                    }
                    let take = if rem < avail { rem } else { avail };
                    self.rows[tid][h].drain_offset =
                        self.rows[tid][h].drain_offset.wrapping_add(take as u8);
                    rem = rem.wrapping_sub(take);
                    drained = drained.wrapping_add(take);
                    if self.rows[tid][h].drain_offset >= self.rows[tid][h].count {
                        // Row fully drained -> pop and schedule credit return for next cycle.
                        self.rows[tid][h] = TRACE_BUFFER_ROW_EMPTY;
                        self.head[tid] = (h.wrapping_add(1)) % ROWS;
                        self.occupied[tid] = self.occupied[tid].wrapping_sub(1);
                        self.pending_return[tid] = self.pending_return[tid].wrapping_add(1);
                    }
                    rows_checked = rows_checked.wrapping_add(1);
                }
                probe!(self.perf_drained_templates += drained as u64);
            }
        }

        // 7. Payload bank read(s) into reserved consecutive rows.
        if let Some(rd) = self.pending_read.try_consume() {
            let tid = rd.tid % NUM_THREADS;
            let need = (rd.read_bank0 as usize).wrapping_add(rd.read_bank1 as usize);
            if !cancelled_tid[tid] && need > 0 && rd.entry_idx < ENTRIES {
                let entry = self.payload[rd.entry_idx];
                if entry.valid
                    && entry.version == rd.expected_version
                    && self.reserved_rows[tid] >= need
                    && self.occupied[tid].wrapping_add(need) <= ROWS
                {
                    if rd.read_bank0 {
                        let pos = (self.head[tid].wrapping_add(self.occupied[tid])) % ROWS;
                        self.rows[tid][pos] = TraceBufferRow {
                            valid: true,
                            entry_idx: rd.entry_idx as u16,
                            version: entry.version,
                            bank_id: 0,
                            count: entry.banks[0].count,
                            validated_prefix: rd.validated_bank0,
                            drain_offset: 0,
                            ft_token: rd.ft_token,
                            templates: pure::unpack_bank(&entry.banks[0].packed),
                        };
                        self.occupied[tid] = self.occupied[tid].wrapping_add(1);
                        self.reserved_rows[tid] = self.reserved_rows[tid].wrapping_sub(1);
                        probe!(self.perf_bank_reads += 1);
                    }
                    if rd.read_bank1 {
                        let pos = (self.head[tid].wrapping_add(self.occupied[tid])) % ROWS;
                        self.rows[tid][pos] = TraceBufferRow {
                            valid: true,
                            entry_idx: rd.entry_idx as u16,
                            version: entry.version,
                            bank_id: 1,
                            count: entry.banks[1].count,
                            validated_prefix: rd.validated_bank1,
                            drain_offset: 0,
                            ft_token: rd.ft_token,
                            templates: pure::unpack_bank(&entry.banks[1].packed),
                        };
                        self.occupied[tid] = self.occupied[tid].wrapping_add(1);
                        self.reserved_rows[tid] = self.reserved_rows[tid].wrapping_sub(1);
                        probe!(self.perf_bank_reads += 1);
                    }
                } else {
                    // Version mismatch or invalid entry: release reserved rows on next cycle.
                    let rel = if need < self.reserved_rows[tid] {
                        need
                    } else {
                        self.reserved_rows[tid]
                    };
                    self.reserved_rows[tid] = self.reserved_rows[tid].wrapping_sub(rel);
                    self.pending_return[tid] = self.pending_return[tid].wrapping_add(rel);
                    probe!(self.perf_version_mismatches += 1);
                }
            }
        }

        // 8. New row reservations from free_rows (cannot consume pending_return).
        for res in self.pending_reserve.drain() {
            let tid = res.tid % NUM_THREADS;
            if !cancelled_tid[tid] && res.rows > 0 && self.free_rows[tid] >= res.rows {
                self.free_rows[tid] = self.free_rows[tid].wrapping_sub(res.rows);
                self.reserved_rows[tid] = self.reserved_rows[tid].wrapping_add(res.rows);
            }
        }
    }
}
