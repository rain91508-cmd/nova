//! L1DCacheCL: VIPT, buffered write-through, never-dirty L1 data cache with
//! Sbuffer (ADR 0045), dual-trigger CBO maintenance, and push-only
//! PL2 refills, converted from `l1dcache_cl.py`
//! (`L1DCache_Block_Spec.md`).
//!
//! Address space (PL2 spec 0/2.1): the CHI NS space rides
//! every port form as `space` and participates in tag
//! equality (one extra tag bit in the internal key form),
//! so the same PA in the Secure and Non-secure spaces is
//! two lines here exactly as in PL2; Sbuffer, staged fills
//! and snoop matching compare the full key.
//!
//! The paired VA/PA load path of the spec (1.1/1.3/1.4/1.6,
//! 2.4/2.5/2.9, 3.3, 4.2; ADR-0005) is the only probe form:
//! the 1.1 prologue and 1.3 status slot are the spec ports the
//! LSQ names for the probe request/response, and no separate
//! PA-probe or probe-cancellation port exists (1.4). The
//! independent PA read (1.4 second form) stays live for resolved
//! retries and NC/exclusive/ordered accesses. The paired lane
//! pipeline is a fixed C0-C4 shift register: prologue acceptance
//! (joint-acceptance refusal is the callee ready condition),
//! C1 LSQ-driven PA continuation (ADR-0010; no direct DTLB port),
//! C2 hazard/bank arbitration, C3 unconditional status slot, C4
//! reserved fast return. Front-end stage split (spec 4.2): C0
//! registers the fingerprint match vector, the selected tag row
//! and the byte-selection span mask; C1 resolves the prediction
//! and registers the physical tag-match vector and the Sbuffer
//! CAM fresh mask as parallel branches; C2 reduces those branch
//! results (hit/way, coverage, miss, hazard retry) before bank
//! arbitration. No stage outcome is consumed before its existing
//! C2/C3/C4 slot, so the externally visible schedule is unchanged.
//! Back-end stage split (spec 4.2): pool service order is a
//! registered rank recomputed at the commit edge, and a local
//! demand registers its selected-byte payload before its
//! presentation cycle (C3 for a fast return, the due-count cycle
//! for a recovery return), so presentation merges only the
//! rank-1 store absorbed in its own cycle. The C3 registration
//! consumes the front stage result directly for the common
//! hit-without-overlay-cover form; overlay-covered, cover-only
//! and line-touched forms register no C3 payload and resolve in
//! the pool lookup exactly as an unregistered demand.
//! PL2 relay overlay (spec 3.5/3.9, FO4 stage B.5): a demand
//! entering WAIT_PL2 registers a selected-byte snapshot of the
//! Sbuffer-fresh view (scalar word, mapped beat, per-position
//! cover and a 2-bit per-position source age: recent-drain
//! older/newer, or live), maintained at absorb, drain, drop
//! and recent-drain expiry, so the relay cycle merges only
//! the rank-1 intake store and the PL2 payload, with no
//! Sbuffer CAM or line-wide fresh mux. Independent cacheable
//! demands carry the same snapshot in a side table allocated
//! at issue. A host patch, an echo-field mismatch, or a full
//! independent table falls back to the full fresh lookup in
//! the relay cycle (named rare case); schedules are unchanged.
//! The PL2 snoop port (spec 1.18/3.10) is
//! integrated: one snoop slot blocks new accesses to its line, a
//! prerequisite Sbuffer drain precedes the invalidation, buffered
//! stores are never discarded, the matching way and prediction
//! validity clear, older fills for the line are suppressed, and
//! the acknowledgment reports `departed` exactly when a valid
//! line was removed. A resident departure queues one
//! `evict_notify` notice (spec 3.7, deduplicated against a
//! same-cycle second cause) and the acknowledgment waits until
//! CacheCtrl accepts that notice (3.10); an absent line queues
//! no notice and PL2 supplies the LSQ event. Demands that lose
//! their copy retry locally.
//! Demands that cannot return fast (wrong/no prediction,
//! multi-sector, bank conflict, Sbuffer cover, hazard retry,
//! miss) hold a response-pool reservation until their single
//! data echo.
//!
//! Speculative PL2 demand (PL2 spec 1.1/3.1) rides the paired
//! pipeline: every eligible cacheable C1 continuation offers a
//! speculative lookup to PL2 on the same edge (the VA prologue
//! itself has no PL2 effect, L1DCache spec 0.2); the fixed
//! Structural RAM organization (spec 2.1/2.3/2.8/2.9): each
//! load lane owns a tag replica and the maintenance path owns
//! its own; a replica is two RAM banks selected by the low set
//! bit with `TAG_ROWS = NUM_SETS / 2` rows, one row holding all
//! tags of a set, and the valid bits are shared registers. The
//! data array is `ASSOC x 4` sector RAM banks indexed
//! `[group][slice][set]` under the spec 2.1 bank mapping, one
//! 16-byte sector per row; a fill selects all sectors of its
//! way and a demand read activates only its requested sectors.
//! Microtag fingerprints are per-lane replicas with shared
//! prediction-valid bits. A fill travels as an explicit staged
//! slot `(valid, line_addr, line_data, way, written_sectors,
//! suppressed)`; publication writes every tag replica and every
//! written data sector before the shared valid bit is set, and
//! the valid bit is set only when all sectors are written
//! (2.8). Per-cycle RAM port claims are recorded in a claim
//! ledger and exposed as probe counters (`state_ram_perf`):
//! arbitrated data-bank reads claim through the ledger and a
//! second claim on a bank defers through the existing
//! arbitration (2.7/3.8). The maintenance replica is one
//! serialized port per tag bank (3.8/4.3): commands, snoops,
//! drains, fills and independent reads that contend for a
//! bank queue in arrival order in `state_maint_q` and exactly
//! one lookup claims the bank per cycle; a loser defers whole
//! in its held slot (exactly once, no partial side effect) and
//! retries as queue head. A command or snoop waiting for a
//! prerequisite drain reserves its queue place and yields the
//! port to that drain; an operation that claims the port but
//! cannot complete (data-bank loss, notice room) rotates to
//! the queue tail, and an operation aged to `MaxDeferrals`
//! losses may bypass a younger queue head once, so no waiter
//! starves behind an ineligible or repeatedly incomplete
//! head. Paired lanes read their own replicas and keep the
//! fixed C2/C3 schedule: a due fast pool lookup reserves its
//! maintenance bank against every maintenance user, and a
//! non-fast pool lookup queues on the same port as any other
//! physical lookup. A fill suppressed by a same-line
//! INVAL/FLUSH or snoop consumes without a lookup, so
//! suppression (6.2) survives deferral of the suppressor.
//! Publication is split for 1RW arbitration (0.2): the
//! scan cycle writes the lane replicas and data sectors,
//! and the next cycle writes the maintenance replica and
//! sets the shared valid bit last (2.8). The maintenance
//! write claims its bank at cycle start, so every
//! maintenance lookup defers behind it; it defers only
//! behind a due fast pool lookup with no registered
//! payload, whose promised presentation keeps the bank.
//! A required tag update blocks a new prologue while the
//! maintenance publication is pending (3.8). A lane whose
//! prologue reads the publication bank in the scan cycle
//! keeps its read: that lane replica write defers to the
//! maintenance-write cycle, beside the maintenance write.
//! capture bit is recorded in the lane slot. A captured miss
//! issues no ordinary C2 demand: at C3 the slot resolves keep
//! (live uncovered miss) or cancel (local hit, complete Sbuffer
//! coverage, hazard retry) and a keep is the demand. A refused
//! capture keeps the ordinary C2 demand timing and budget.

use crate::cl::params::{CACHE_BLK_SIZE, DCACHE_READ_PORTS, RESPONSE_BUFFER_DEPTH};
use crate::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, DcacheBankByte, EvictNotify, L1DPL2LoadReq,
    L1DPL2LoadResp, L1DPL2StoreReq, L1DPL2StoreResp, LoadDCacheResp, LoadToDCacheReq, Pl2LookupOffer,
    Pl2Resolve,
    PL2RefillPush, PairedLoadContinuation, PairedLoadPrologue, PairedLoadResp, PairedLoadStatus,
    SnoopInvAck, SnoopInvReq, StoreDCacheResp, StoreToDCacheReq, UndrainedProbeResp,
    CACHE_LINE_ZERO, CBO_CLEAN, CBO_FLUSH,
    CBO_INVAL, CBO_NONE, CBO_ZERO, RELEASE_ID_NONE, SNOOP_INV_ACK_EMPTY,
    DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO, MEM_TYPE_CACHEABLE,
};
use ratchet::{cl_component, cl_impl, probe, Caller, ClTrace, Pending, PendingBatch, ProbeState};

pub const L1D_NUM_SBUF_LINES: usize = 16;
/// Data sectors per line (spec 7 `SectorsPerLine`): 64-byte
/// line, 16-byte sector RAM rows (spec 2.1).
pub const L1D_SECTORS_PER_LINE: usize = 4;
pub const L1D_SECTOR_BYTES: usize = 16;
/// One data RAM row: a single sector.
pub type L1dSectorBytes = [u8; L1D_SECTOR_BYTES];
pub const L1D_SECTOR_ZERO: L1dSectorBytes = [0; L1D_SECTOR_BYTES];
/// All sectors written: the publication gate mask (spec 2.8).
pub const L1D_SECTOR_MASK_ALL: u8 = 0xF;

/// Staged fill slot (spec 2.3): owns its destination way from
/// victim selection through publication or suppression.
/// `written_sectors` records the sectors prepared for the data
/// RAM write; publication sets the shared valid bit only when
/// it is `L1D_SECTOR_MASK_ALL` (spec 2.8).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct StagedFillSlot {
    pub valid: bool,
    pub line_addr: u64,
    pub line_data: CacheLineBytes,
    pub way: usize,
    pub written_sectors: u8,
    pub suppressed: bool,
}
pub const STAGED_FILL_EMPTY: StagedFillSlot = StagedFillSlot {
    valid: false,
    line_addr: 0,
    line_data: CACHE_LINE_ZERO,
    way: 0,
    written_sectors: 0,
    suppressed: false,
};

/// Pending maintenance-replica publication (spec 0.2/2.8):
/// the scan cycle wrote the lane replicas and data sectors
/// and cleared the old valid bit on a replacement; this
/// slot carries the line and way to the next cycle, whose
/// maintenance tag write sets the shared valid bit last.
/// The fill slot stays occupied through publication, so no
/// second fill scans while this slot is valid.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct MaintPubSlot {
    pub valid: bool,
    pub line_addr: u64,
    pub way: usize,
    /// Lane replicas whose write deferred from the scan
    /// cycle because that lane read the publication bank.
    pub lane_mask: u8,
    /// Fast-presentation losses; at `L1D_MAX_DEFERRALS`
    /// the write wins the bank (spec 3.8 aging).
    pub defer: u8,
}
pub const MAINT_PUB_EMPTY: MaintPubSlot = MaintPubSlot {
    valid: false,
    line_addr: 0,
    way: 0,
    lane_mask: 0,
    defer: 0,
};

/// Per-cycle RAM port activity (spec 2.1/2.7), accumulated in
/// the step delta and exposed to the testbench as probe state.
/// Design logic never reads it. `ram_port_conflicts` counts a
/// second operation claimed on one RAM bank in one cycle
/// (tag replica bank, microtag replica, or a data bank write
/// against a claimed read); arbitrated data reads never grant
/// twice -- they defer and count in `data_bank_deferrals`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct L1dRamPerf {
    pub tag_lane_reads: u64,
    pub tag_maint_reads: u64,
    pub tag_replica_writes: u64,
    pub microtag_reads: u64,
    pub microtag_writes: u64,
    pub data_sector_reads: u64,
    pub data_sector_writes: u64,
    pub data_bank_deferrals: u64,
    /// Maintenance-port losses (spec 3.8/4.3): a command,
    /// snoop, drain, fill, independent read or pool lookup
    /// deferred whole because its maintenance bank was
    /// claimed, queued ahead of it, or reserved for a due
    /// fast pool lookup.
    pub maint_deferrals: u64,
    pub ram_port_conflicts: u64,
    pub fill_publications: u64,
}
pub const L1D_RAM_PERF_ZERO: L1dRamPerf = L1dRamPerf {
    tag_lane_reads: 0,
    tag_maint_reads: 0,
    tag_replica_writes: 0,
    microtag_reads: 0,
    microtag_writes: 0,
    data_sector_reads: 0,
    data_sector_writes: 0,
    data_bank_deferrals: 0,
    maint_deferrals: 0,
    ram_port_conflicts: 0,
    fill_publications: 0,
};

/// One cycle of RAM port claims (spec 2.1: each RAM is 1RW,
/// one operation per cycle). A claim returns false when the
/// bank already carries an operation this cycle; the caller
/// either defers through its existing arbitration (data reads)
/// or counts a port conflict (tag classification scans whose
/// phase schedule is fixed). Identical-sector data reads share
/// one claim (spec 2.7).
#[derive(Clone, Copy)]
struct RamPortLedger {
    tag_lane: [[bool; 2]; 4],
    tag_maint: [bool; 2],
    microtag: [bool; 4],
    data_read: [Option<(u64, usize)>; 128],
    data_write: [bool; 128],
}
const RAM_LEDGER_EMPTY: RamPortLedger = RamPortLedger {
    tag_lane: [[false; 2]; 4],
    tag_maint: [false; 2],
    microtag: [false; 4],
    data_read: [None; 128],
    data_write: [false; 128],
};

/// Maintenance-port contender classes (spec 3.8), numbered
/// in phase order: the order their phases attempt the port
/// within a cycle. The queue gate uses the phase order only
/// for work conservation (a head whose phase already passed
/// without claiming does not idle the port); arrival order
/// among contenders is the queue order itself.
pub const MAINT_FILL: u8 = 0;
pub const MAINT_INDEP: u8 = 1;
pub const MAINT_STORE: u8 = 2;
pub const MAINT_CTRL: u8 = 3;
pub const MAINT_DRAIN: u8 = 4;
pub const MAINT_SNOOP: u8 = 5;
pub const MAINT_POOL: u8 = 6;
/// Contenders queued per maintenance bank. Overflow drops
/// the queue place, never the operation: the held slot
/// retries and its deferral count ages it to a bypass.
pub const L1D_MAINT_Q_DEPTH: usize = 16;

/// One queued maintenance-port contender: class plus the
/// slot identity within the class (independent lane, Sbuffer
/// entry, pool entry; zero for the single-slot classes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct MaintQEntry {
    pub valid: bool,
    pub class: u8,
    pub id: u8,
}
pub const MAINT_Q_ENTRY_EMPTY: MaintQEntry = MaintQEntry {
    valid: false,
    class: 0,
    id: 0,
};
/// One maintenance bank queue: FIFO entries plus live count,
/// a single state field so pure queue helpers take one
/// mutable parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct MaintQueue {
    pub entries: [MaintQEntry; L1D_MAINT_Q_DEPTH],
    pub count: usize,
}
pub const MAINT_Q_EMPTY: MaintQueue = MaintQueue {
    entries: [MAINT_Q_ENTRY_EMPTY; L1D_MAINT_Q_DEPTH],
    count: 0,
};
pub const L1D_EVICT_STAGE_CAP: usize = 3;
pub const L1D_EVICT_Q_DEPTH: usize = 4;
pub const L1D_ACK_Q_DEPTH: usize = 2;
/// Snoop acknowledgment queue (spec 2.6): the snoop slot frees
/// when its acknowledgment is queued, so a stalled PL2 sink
/// backpressures further snoop intake instead of losing an ack.
pub const L1D_SNOOP_ACK_Q_DEPTH: usize = 2;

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
    tid: usize,
    idx: usize,
    is_frag1: bool,
}

/// Outstanding independent cacheable demands carrying a relay
/// overlay snapshot (spec 3.5/3.9): allocated at PL2 issue,
/// maintained like a WAIT_PL2 pool snapshot, freed at relay.
/// A full table does not backpressure issue; that demand's
/// relay resolves by the full Sbuffer-fresh lookup instead
/// (named rare case, no schedule change).
pub const L1D_RELAY_SNAP_DEPTH: usize = 16;

/// Selected-byte Sbuffer-fresh snapshot for one independent
/// PL2 demand: the fresh bytes at the demand's selected
/// positions only, with per-position cover and source age
/// (`relay_ttl`: 2 bits per scalar byte then per mapped lane;
/// 1 = older recent-drain, 2 = newer recent-drain, 3 = live
/// entry or absorbed intake, 0 = uncovered).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct RelaySnapEntry {
    valid: bool,
    tid: usize,
    idx: usize,
    is_frag1: bool,
    paddr: u64,
    size: u8,
    use_bank_map: bool,
    bank_map: [DcacheBankByte; 16],
    data: u64,
    beat_data: [u8; 16],
    scalar_cover: u8,
    beat_cover: u16,
    relay_ttl: u64,
    patch_gen: u32,
}

const RELAY_SNAP_EMPTY: RelaySnapEntry = RelaySnapEntry {
    valid: false,
    tid: 0,
    idx: 0,
    is_frag1: false,
    paddr: 0,
    size: 0,
    use_bank_map: false,
    bank_map: DCACHE_BANK_MAP_EMPTY,
    data: 0,
    beat_data: DCACHE_BEAT_ZERO,
    scalar_cover: 0,
    beat_cover: 0,
    relay_ttl: 0,
    patch_gen: 0,
};

/// PLRU touch staging capacity: legacy PA hits plus paired hits in
/// one cycle (at most `2 * N_RD`); construct rejects wider configs.
pub const L1D_TOUCH_CAP: usize = 8;

/// Spec 7 `MaxDeferrals`: eligible losses after which a pending
/// drain (3.8) or an independent PA read (3.8) gains priority.
pub const L1D_MAX_DEFERRALS: u8 = 8;

/// Paired pipeline stages held in state: C1 continuation due,
/// C2 arbitration due, C3 status due. A C0 prologue enters the
/// first stage at the acceptance edge; the C4 fast return is
/// presented from the response pool (spec 2.4/2.5/4.2).
pub const L1D_PAIRED_STAGES: usize = 3;

/// Ways held in a paired slot's C0 tag-row snapshot (spec 4.2:
/// the selected tag RAM is read at C0, compared at C1). The
/// construct bound keeps the snapshot a fixed register row.
pub const L1D_PAIRED_TAG_ROW_WAYS: usize = 8;

const PAIRED_UNDECIDED: u8 = 0;
const PAIRED_NO_DEMAND: u8 = 1;
const PAIRED_DEMAND: u8 = 2;

const DEMAND_LOCAL: u8 = 0;
const DEMAND_NEED_PL2: u8 = 1;
const DEMAND_WAIT_PL2: u8 = 2;
const DEMAND_RESULT: u8 = 3;

/// One paired lane pipeline slot (spec 2.4): prologue identity and
/// byte selection, predicted way, continuation outcome and the
/// verified lookup result retained through the status slot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PairedSlot {
    pub valid: bool,
    /// Holds a response-pool reservation (spec 2.5); released on a
    /// cancelled/NC continuation or on transfer to the pool.
    pub reserved: bool,
    /// Demand already transferred to the response pool (PL2 issued
    /// at C2); the slot then owes only its C3 status.
    pub pooled: bool,
    pub tid: usize,
    /// Per-hart order position from the prologue (spec 1.1),
    /// carried to the PL2 demand (spec 1.8).
    pub order: u64,
    pub idx: usize,
    pub is_frag1: bool,
    pub cflow_hint: usize,
    pub vaddr: u64,
    pub size: u8,
    pub use_bank_map: bool,
    pub bank_map: [DcacheBankByte; 16],
    pub pred_valid: bool,
    pub pred_way: usize,
    pub outcome: u8,
    pub paddr: u64,
    pub hit: bool,
    pub hit_way_valid: bool,
    pub hit_way: usize,
    pub staged_hit: bool,
    pub sbuf_cover: bool,
    pub miss: bool,
    /// Superseding invalidation: discard the lookup, repeat it
    /// from the pool (spec 3.10 local retry form).
    pub hazard_retry: bool,
    pub data_on_time: bool,
    /// PL2 captured the C1 speculative offer for this slot
    /// (PL2 spec 1.1); the C3 resolution owes keep or cancel.
    pub spec_captured: bool,
    /// Per-lane offer generation identifying the capture with
    /// its lane and acceptance edge (PL2 spec 1.1).
    pub spec_generation: u32,
    /// C0-registered fingerprint match vector, one bit per way;
    /// uniqueness and suppression resolve at C1 (spec 2.9/4.2).
    pub pred_match: u32,
    /// Ways cleared at the C0 edge (invalidation or refill
    /// replacement in the selected set): suppresses a prediction
    /// on the way and clears the tag-row snapshot bit.
    pub c0_clear_mask: u32,
    /// A predictor training write to the selected set at C0
    /// suppresses prediction for this slot (spec 2.9).
    pub pred_train_suppress: bool,
    /// Byte-selection span mask captured at C0 (spec 3.1);
    /// Sbuffer coverage reduces against it at C2.
    pub span_mask: u64,
    /// C0 tag-row snapshot of the selected set (VIPT index is
    /// inside the page offset, so the VA set is the PA set).
    pub tag_row_tag: [u64; L1D_PAIRED_TAG_ROW_WAYS],
    pub tag_row_valid: u32,
    /// Refill published at the C0 edge, if any: at C1 it is a
    /// resident-form candidate beside the snapshot row.
    pub c0_fill_valid: bool,
    pub c0_fill_line: u64,
    pub c0_fill_way: usize,
    /// C1-registered physical tag-match vector, one bit per way;
    /// hit/way reduction happens at C2 (spec 4.2).
    pub tag_match: u32,
    /// C1 staged-fill candidate (fill arriving at C1 wins over
    /// a resident way, spec 3.1) and its victim way.
    pub staged_match: bool,
    pub staged_way: usize,
    /// The C0-edge refill line equals the continuation line.
    pub c0_fill_match: bool,
    /// C1-registered Sbuffer CAM result: freshest byte mask for
    /// the continuation line (live entry plus same-cycle absorb
    /// intake). Coverage reduces against `span_mask` at C2; the
    /// byte payload itself is not registered; a demand whose
    /// selected bytes carry overlay cover resolves its payload
    /// in the pool lookup (spec 3.9).
    pub sbuf_fresh_mask: u64,
    /// C1 hazard bits, reduced with the hit result at C2.
    pub hazard_c1: bool,
    pub hazard_snoop_c1: bool,
    /// A C2-cycle commit can change this line's lookup outcome
    /// or selected bytes after the C1 branch results registered
    /// (same-line absorb intake, refill install, Sbuffer drain
    /// or drop, invalidation, snoop): the C3 payload stage must
    /// not register a payload from the slot result, and the
    /// demand falls back to the pool lookup exactly as an
    /// unregistered demand (spec 4.2).
    pub payload_poison: bool,
}

pub const PAIRED_SLOT_EMPTY: PairedSlot = PairedSlot {
    valid: false,
    reserved: false,
    pooled: false,
    tid: 0,
    order: 0,
    idx: 0,
    is_frag1: false,
    cflow_hint: 0,
    vaddr: 0,
    size: 0,
    use_bank_map: false,
    bank_map: DCACHE_BANK_MAP_EMPTY,
    pred_valid: false,
    pred_way: 0,
    outcome: PAIRED_UNDECIDED,
    paddr: 0,
    hit: false,
    hit_way_valid: false,
    hit_way: 0,
    staged_hit: false,
    sbuf_cover: false,
    miss: false,
    hazard_retry: false,
    data_on_time: false,
    spec_captured: false,
    spec_generation: 0,
    pred_match: 0,
    c0_clear_mask: 0,
    pred_train_suppress: false,
    span_mask: 0,
    tag_row_tag: [0; L1D_PAIRED_TAG_ROW_WAYS],
    tag_row_valid: 0,
    c0_fill_valid: false,
    c0_fill_line: 0,
    c0_fill_way: 0,
    tag_match: 0,
    staged_match: false,
    staged_way: 0,
    c0_fill_match: false,
    sbuf_fresh_mask: 0,
    hazard_c1: false,
    hazard_snoop_c1: false,
    payload_poison: false,
};

/// One response-pool demand (spec 2.5): covers the demand through
/// bank retry, PL2 access and output backpressure until its one
/// data echo (spec 1.6) is accepted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PairedDemand {
    pub valid: bool,
    pub state: u8,
    pub lane: usize,
    pub tid: usize,
    /// Per-hart order position from the prologue (spec 1.1).
    pub order: u64,
    pub idx: usize,
    pub is_frag1: bool,
    pub cflow_hint: usize,
    pub paddr: u64,
    pub size: u8,
    pub use_bank_map: bool,
    pub bank_map: [DcacheBankByte; 16],
    /// Cycles until presentation eligibility, counting the cycle
    /// the entry is in state: 1 presents this cycle. Fast entries
    /// are created at C3 with 1 (present at C4); recovery entries
    /// with 2 (present no earlier than C5).
    pub due_in: u8,
    /// Reserved fast return (spec 4.2): bank grant already held.
    pub fast: bool,
    pub hit_way_valid: bool,
    pub hit_way: usize,
    pub age: u64,
    /// Registered service rank among live pool entries (fast
    /// first, then age, then slot index), recomputed at the
    /// commit edge of the cycle that last changed the pool.
    /// Pool service scatters entries by rank instead of running
    /// a serial age-compare priority scan in the presentation
    /// cycle.
    pub rank: u8,
    /// Eligible bank losses while due or becoming due
    /// (spec 3.8): at `L1D_MAX_DEFERRALS` the entry is
    /// promoted and its grant precedes a fill write and a
    /// promoted drain merge, bounding bank-retry latency
    /// under a sustained write stream.
    pub bank_defer: u8,
    /// Registered selected-byte payload for a local demand:
    /// base bytes with the Sbuffer overlay already applied,
    /// computed in the cycle before presentation eligibility
    /// (C3 for a fast return, the due-count cycle for a
    /// recovery return). Presentation then merges only the
    /// rank-1 store absorbed in the presentation cycle.
    /// `payload_cover` marks selected bytes supplied by the
    /// overlay (scalar byte `i` is bit `i`, mapped lane `n`
    /// is bit `n`); it also lets a same-line staged refill
    /// replace only the uncovered base bytes. Cleared when a
    /// commit between computation and presentation can change
    /// the lookup outcome, in which case presentation repeats
    /// the full lookup exactly as an unregistered demand.
    pub payload_valid: bool,
    pub payload_hit: bool,
    pub payload_staged: bool,
    pub payload_way_valid: bool,
    pub payload_way: usize,
    pub payload_cover: u16,
    pub payload_patch_gen: u32,
    /// Relay overlay snapshot (spec 3.5/3.9): while WAIT_PL2,
    /// `data`/`beat_data` hold the Sbuffer-fresh selected
    /// bytes, `payload_cover` the mapped-lane cover,
    /// `relay_scalar_cover` the scalar-byte cover and
    /// `relay_ttl` the 2-bit per-position source age (scalar
    /// bytes first, then mapped lanes; 1 older recent-drain,
    /// 2 newer recent-drain, 3 live/absorbed, 0 uncovered).
    /// Captured at WAIT entry and maintained at absorb,
    /// drain, drop and expiry, so relay merges only the
    /// rank-1 intake store. `payload_patch_gen` is the host
    /// patch generation at capture; a later patch invalidates
    /// the snapshot and relay falls back to the full lookup.
    pub relay_valid: bool,
    pub relay_scalar_cover: u8,
    pub relay_ttl: u64,
    pub data: u64,
    pub beat_data: [u8; 16],
    pub fault: u16,
    pub exok: bool,
}

pub const PAIRED_DEMAND_EMPTY: PairedDemand = PairedDemand {
    valid: false,
    state: DEMAND_LOCAL,
    lane: 0,
    tid: 0,
    order: 0,
    idx: 0,
    is_frag1: false,
    cflow_hint: 0,
    paddr: 0,
    size: 0,
    use_bank_map: false,
    bank_map: DCACHE_BANK_MAP_EMPTY,
    due_in: 0,
    fast: false,
    hit_way_valid: false,
    hit_way: 0,
    age: 0,
    rank: 0,
    bank_defer: 0,
    payload_valid: false,
    payload_hit: false,
    payload_staged: false,
    payload_way_valid: false,
    payload_way: 0,
    payload_cover: 0,
    payload_patch_gen: 0,
    relay_valid: false,
    relay_scalar_cover: 0,
    relay_ttl: 0,
    data: 0,
    beat_data: DCACHE_BEAT_ZERO,
    fault: 0,
    exok: false,
};

/// Way-predictor training update (spec 2.9), applied at commit
/// only if the physical line still occupies the way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct TrainOp {
    index: usize,
    way: usize,
    tag: u64,
    fingerprint: u8,
}

/// Result of one physical demand lookup (spec 3.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LookupRes {
    hit: bool,
    hit_way_valid: bool,
    hit_way: usize,
    staged_hit: bool,
    sbuf_cover: bool,
    base_line: CacheLineBytes,
    fresh_data: CacheLineBytes,
    fresh_mask: u64,
}

/// Response-channel tags. Value 0 was the retired legacy probe
/// channel; it stays reserved so load/store values do not
/// renumber.
#[allow(dead_code)]
const CHAN_PROBE: u8 = 0;
const CHAN_LOAD: u8 = 1;
const CHAN_STORE: u8 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct RespEntry {
    chan: u8,
    tid: usize,
    key: usize,
    is_frag1: bool,
    data: u64,
    beat_data: [u8; 16],
    exok: bool,
    fault: u16,
    cflow_hint: usize,
    /// Spec 1.6 retry echo for the load channel; the
    /// independent path always clears it (local retry, 3.10).
    retry: bool,
    /// Cycles this load result has waited in response
    /// storage; at `L1D_MAX_DEFERRALS` it reserves one slot
    /// of the shared load-response width against paired
    /// presentations (spec 1.6 width R in total).
    age: u8,
}

/// Independent store-result storage depth (spec 2.5): two
/// pushes per cycle at most (absorbed store, PL2 store
/// relay) against one emission per cycle (spec 1.7).
const L1D_STORE_RESP_DEPTH: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct SbufEntry {
    pub valid: bool,
    pub tid: usize,
    pub order: u64,
    pub line_addr: u64,
    pub line_data: CacheLineBytes,
    pub line_mask: u64,
    pub ordered: bool,
    pub stamp: u64,
}

pub const SBUF_ENTRY_EMPTY: SbufEntry = SbufEntry {
    valid: false,
    tid: 0,
    order: 0,
    line_addr: 0,
    line_data: CACHE_LINE_ZERO,
    line_mask: 0,
    ordered: false,
    stamp: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct SbufAbsorb {
    tid: usize,
    order: u64,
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

/// The one snoop slot (spec 2.6): retains the physical line and
/// snoop identity from acceptance until the invalidation applies
/// and its acknowledgment is queued. While live, new accesses to
/// the line block and a prerequisite drain goes first (3.10).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct SnoopSlot {
    pub valid: bool,
    pub line_addr: u64,
    pub snoop_id: u16,
    /// Release-event acknowledgment owed to PL2 for this
    /// snoop (spec 1.18 encoding); clear for a downgrade
    /// departure, whose notice carries the plain identity.
    pub event: bool,
    /// A fill that claimed the maintenance port ahead of
    /// this snoop replaced the snoop line and staged the
    /// single departure notice (3.7): the snoop scan then
    /// finds the line absent, but the removal is still
    /// this snoop's shared departure, so the ack reports
    /// `departed` and waits for that notice.
    pub departed_shared: bool,
}

pub const SNOOP_SLOT_EMPTY: SnoopSlot = SnoopSlot {
    valid: false,
    line_addr: 0,
    snoop_id: 0,
    event: false,
    departed_shared: false,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct L1DStepDelta<const N_RD: usize, const RESP_DEPTH: usize, const NUM_SBUF: usize> {
    /// Response storage after this cycle's per-channel emission
    /// (spec 1.6/1.7 widths, 2.5 independent store storage) and
    /// pushes, compacted to index 0.
    next_fifo_data: [RespEntry; RESP_DEPTH],
    next_fifo_count: usize,
    next_store_fifo_data: [RespEntry; L1D_STORE_RESP_DEPTH],
    next_store_fifo_count: usize,
    evict_pop_count: usize,
    evict_push_count: usize,
    evict_push: [u64; L1D_EVICT_STAGE_CAP],
    evict_push_id: [u16; L1D_EVICT_STAGE_CAP],
    ack_pop_count: usize,
    ack_push_count: usize,
    ack_push: [u16; L1D_ACK_Q_DEPTH],
    inval_count: usize,
    invals: [InvalOp; 4],
    next_snoop: SnoopSlot,
    next_sbuf_attempted: [bool; NUM_SBUF],
    snoop_ack_pop: bool,
    snoop_ack_push: Option<SnoopInvAck>,
    /// Evict-notice transfers still owed before the pushed
    /// snoop ack may emit (spec 3.10); zero for an absent line.
    snoop_ack_push_wait: usize,
    sbuf_absorb: Option<SbufAbsorb>,
    sbuf_drop_idx: [Option<usize>; 2],
    sbuf_drain: Option<DrainOp>,
    touch_count: usize,
    touches: [TouchOp; L1D_TOUCH_CAP],
    refill_commit: Option<StagedFillSlot>,
    /// Maintenance-replica publication completing this
    /// cycle (spec 0.2/2.8), and the slot carried to the
    /// next cycle (a deferred completion or a new fill).
    maint_pub_write: Option<MaintPubSlot>,
    next_maint_pub: MaintPubSlot,
    /// Lane replica writes deferred from this cycle's fill
    /// publication to the maintenance-write cycle.
    refill_lane_defer: u8,
    ram_perf: L1dRamPerf,
    /// Data-bank 1RW overlaps this cycle (spec 0.2): a write
    /// bank (refill commit or Sbuffer drain merge) that a
    /// granted read bank or the other write also names.
    /// Granted reads are the independent reads, C3 payload
    /// registrations and due pool lookups allocated in the
    /// reservation scan; a registered payload presents from
    /// its register and names no read bank. Counted here so
    /// any arbitration residue is visible. Must stay zero.
    data_1rw_violation_count: usize,
    next_held_load: [Option<LoadToDCacheReq>; N_RD],
    next_held_load_defer: [u8; N_RD],
    next_sbuf_defer: [u8; NUM_SBUF],
    next_fill_defer: u8,
    next_held_store: Option<StoreToDCacheReq>,
    next_held_pl2_load_resp: [Option<L1DPL2LoadResp>; N_RD],
    next_held_pl2_store_resp: Option<L1DPL2StoreResp>,
    next_held_ctrl_cmd: Option<CacheCtrlCmd>,
    next_maint_q: [MaintQueue; 2],
    next_maint_defer_store: u8,
    next_maint_defer_ctrl: u8,
    next_maint_defer_snoop: u8,
    next_bypass: [BypassEntry; L1D_BYPASS_DEPTH],
    next_relay_snap: [RelaySnapEntry; L1D_RELAY_SNAP_DEPTH],
    next_paired_pipe: [[PairedSlot; L1D_PAIRED_STAGES]; N_RD],
    next_paired_pool: [PairedDemand; RESP_DEPTH],
    next_paired_stamp: u64,
    next_spec_gen: [u32; N_RD],
    train_count: usize,
    trains: [TrainOp; N_RD],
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

    /// Internal line-key form (PL2 spec section 0/2.1): the
    /// CHI address space rides bit 63 of every internal
    /// address/line field, above PAWidth (50), so tag
    /// extraction carries it as one extra tag bit and every
    /// local comparison (tag, MSHR, victim, snoop, Sbuffer,
    /// push, waiter) compares the full key. The set index
    /// and byte offset are unchanged. This form never
    /// crosses a port: intake folds `space` in, emission
    /// splits it back out beside the clean PA.
    pub fn key_addr(space: u8, addr: u64) -> u64 {
        (addr & !(1u64 << 63)) | ((space as u64 & 1) << 63)
    }
    pub fn key_space(key: u64) -> u8 {
        (key >> 63) as u8
    }
    pub fn key_pa(key: u64) -> u64 {
        key & !(1u64 << 63)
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
    /// combining 2-cycle `recent_drain` + committed `state_sbuf` + same-cycle absorb/intake store.
    pub fn sbuf_fresh(
        line_addr: u64,
        recent_drain: &[SbufEntry; 2],
        sbuf: &[SbufEntry],
        intake_store: Option<StoreToDCacheReq>,
    ) -> (CacheLineBytes, u64) {
        let mut data = CACHE_LINE_ZERO;
        let mut mask = 0u64;
        let mut ri = 2usize;
        while ri > 0 {
            ri = ri.wrapping_sub(1);
            let rd = recent_drain[ri];
            if rd.valid && rd.line_addr == line_addr {
                data = overlay_lines(&data, &rd.line_data, rd.line_mask);
                mask |= rd.line_mask;
            }
        }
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

    /// Spec 2.9 microtag fingerprint: XOR of the `MicrotagWidth`
    /// (8-bit) groups of the virtual page number, high group
    /// zero-extended. Page offset width is 12 (spec 7).
    pub fn microtag_fingerprint(vaddr: u64) -> u8 {
        let mut vpn = vaddr.wrapping_shr(12);
        let mut fp = 0u8;
        while vpn != 0 {
            fp ^= (vpn & 0xFF) as u8;
            vpn = vpn.wrapping_shr(8);
        }
        fp
    }

    /// Sector mask (16-byte sectors, spec 7) touched by a scalar
    /// span or a mapped byte selection (spec 3.1).
    pub fn sector_mask(
        offset: usize,
        size: usize,
        use_bank_map: bool,
        bank_map: &[DcacheBankByte; 16],
    ) -> u8 {
        let mut mask = 0u8;
        if use_bank_map {
            let mut n = 0usize;
            while n < 16 {
                if bank_map[n].present {
                    let off = n.wrapping_add(16usize.wrapping_mul(bank_map[n].bankaddr as usize));
                    if off < CACHE_BLK_SIZE {
                        mask |= 1u8.wrapping_shl((off / 16) as u32);
                    }
                }
                n += 1;
            }
        } else {
            let mut i = 0usize;
            while i < size {
                let off = offset.wrapping_add(i);
                if off < CACHE_BLK_SIZE {
                    mask |= 1u8.wrapping_shl((off / 16) as u32);
                }
                i += 1;
            }
        }
        mask
    }

    /// Data RAM bank for `(set, way, sector)` (spec 2.1): the
    /// XOR-swizzled mapping at the default geometry, the direct
    /// mapping otherwise.
    pub fn bank_id(set: usize, way: usize, sector: usize, num_sets: usize, assoc: usize) -> usize {
        if num_sets == 64 && assoc == 8 {
            let group = way ^ (set & 0x7) ^ ((set >> 5) & 0x1);
            let slice = sector ^ ((set >> 3) & 0x3);
            (group << 2) | slice
        } else {
            way.wrapping_mul(4).wrapping_add(sector)
        }
    }

    /// Tag RAM bank for a set (spec 2.1): the low set bit.
    pub fn tag_bank(set: usize) -> usize {
        set & 1
    }
    /// Tag RAM row for a set (spec 2.1): the remaining set bits.
    pub fn tag_row(set: usize) -> usize {
        set >> 1
    }
    /// Data RAM group (bank high bits) for `(set, way, sector)`
    /// under the spec 2.1 mapping; the storage array is indexed
    /// `[group][slice][set]`.
    pub fn data_group(set: usize, way: usize, sector: usize, num_sets: usize, assoc: usize) -> usize {
        bank_id(set, way, sector, num_sets, assoc) >> 2
    }
    /// Data RAM slice (bank low bits) for `(set, way, sector)`.
    pub fn data_slice(set: usize, way: usize, sector: usize, num_sets: usize, assoc: usize) -> usize {
        bank_id(set, way, sector, num_sets, assoc) & 3
    }
    /// Accumulate one cycle of RAM port activity into the
    /// probe total (testbench-visible only).
    pub fn ram_perf_add(a: super::L1dRamPerf, b: super::L1dRamPerf) -> super::L1dRamPerf {
        super::L1dRamPerf {
            tag_lane_reads: a.tag_lane_reads.wrapping_add(b.tag_lane_reads),
            tag_maint_reads: a.tag_maint_reads.wrapping_add(b.tag_maint_reads),
            tag_replica_writes: a.tag_replica_writes.wrapping_add(b.tag_replica_writes),
            microtag_reads: a.microtag_reads.wrapping_add(b.microtag_reads),
            microtag_writes: a.microtag_writes.wrapping_add(b.microtag_writes),
            data_sector_reads: a.data_sector_reads.wrapping_add(b.data_sector_reads),
            data_sector_writes: a.data_sector_writes.wrapping_add(b.data_sector_writes),
            data_bank_deferrals: a.data_bank_deferrals.wrapping_add(b.data_bank_deferrals),
            maint_deferrals: a.maint_deferrals.wrapping_add(b.maint_deferrals),
            ram_port_conflicts: a.ram_port_conflicts.wrapping_add(b.ram_port_conflicts),
            fill_publications: a.fill_publications.wrapping_add(b.fill_publications),
        }
    }

    pub fn claim_tag_lane(l: &mut super::RamPortLedger, lane: usize, set: usize) -> bool {
        if lane >= 4 {
            return false;
        }
        let bank = set & 1;
        if l.tag_lane[lane][bank] {
            return false;
        }
        l.tag_lane[lane][bank] = true;
        true
    }
    pub fn claim_tag_maint(l: &mut super::RamPortLedger, set: usize) -> bool {
        let bank = set & 1;
        if l.tag_maint[bank] {
            return false;
        }
        l.tag_maint[bank] = true;
        true
    }
    /// True when `(class, id)` already holds a place in the
    /// bank queue (spec 3.8 arrival order).
    pub fn maint_q_contains(q: &super::MaintQueue, class: u8, id: u8) -> bool {
        let mut i = 0usize;
        while i < q.count && i < super::L1D_MAINT_Q_DEPTH {
            if q.entries[i].valid && q.entries[i].class == class && q.entries[i].id == id {
                return true;
            }
            i += 1;
        }
        false
    }
    /// Queue a contender at the tail (arrival order);
    /// deduplicated, and a full queue drops the place, never
    /// the operation (the held slot ages to a bypass).
    pub fn maint_q_push(q: &mut super::MaintQueue, class: u8, id: u8) {
        if maint_q_contains(q, class, id) {
            return;
        }
        if q.count < super::L1D_MAINT_Q_DEPTH {
            q.entries[q.count] = super::MaintQEntry {
                valid: true,
                class,
                id,
            };
            q.count += 1;
        }
    }
    /// Re-queue a contender at the head: it claimed the port
    /// this cycle but lost a downstream grant to a promoted
    /// contender that progresses this cycle, so it keeps the
    /// oldest arrival place for the next cycle instead of
    /// rotating behind every younger contender.
    pub fn maint_q_push_front(q: &mut super::MaintQueue, class: u8, id: u8) {
        if maint_q_contains(q, class, id) {
            return;
        }
        if q.count < super::L1D_MAINT_Q_DEPTH {
            let mut i = q.count;
            while i > 0 {
                q.entries[i] = q.entries[i - 1];
                i -= 1;
            }
            q.entries[0] = super::MaintQEntry {
                valid: true,
                class,
                id,
            };
            q.count += 1;
        }
    }
    /// Remove a contender (claimed, completed, or yielded).
    pub fn maint_q_remove(q: &mut super::MaintQueue, class: u8, id: u8) {
        let mut i = 0usize;
        while i < q.count && i < super::L1D_MAINT_Q_DEPTH {
            if q.entries[i].valid && q.entries[i].class == class && q.entries[i].id == id {
                let mut j = i;
                while j + 1 < q.count {
                    q.entries[j] = q.entries[j + 1];
                    j += 1;
                }
                q.count -= 1;
                q.entries[q.count] = super::MAINT_Q_ENTRY_EMPTY;
                return;
            }
            i += 1;
        }
    }
    /// Maintenance-port gate for one bank (spec 3.8/4.3):
    /// the contender may claim the bank this cycle when the
    /// bank is unclaimed and it is the queue head (or the
    /// queue is empty), when it is the prerequisite drain a
    /// queued waiter yields to (`bypass_head`), when the
    /// head's phase already passed this cycle without
    /// claiming (work conservation; the head keeps its
    /// place), or when it has aged to `MaxDeferrals` losses
    /// losses (one bypass). `promoted_bypass_queue` is the
    /// caller's judgment that bypassing its own queue place
    /// cannot starve the head: the head is ineligible this
    /// cycle, a same-class contender whose aging also
    /// promotes it, or a class whose aging resets on the
    /// claim. Fill and drain never bypass from inside the
    /// queue -- their aging bars younger write-bank grants,
    /// and FIFO order inside the queue breaks the
    /// fill-versus-drain write-bank cycle).
    pub fn maint_gate(
        q: &super::MaintQueue,
        class: u8,
        id: u8,
        promoted: bool,
        bypass_head: bool,
        promoted_bypass_queue: bool,
        bank_claimed: bool,
    ) -> bool {
        if bank_claimed {
            return false;
        }
        if q.count == 0 || !q.entries[0].valid {
            return true;
        }
        let head = q.entries[0];
        if head.class == class && head.id == id {
            return true;
        }
        if bypass_head || head.class < class {
            return true;
        }
        promoted && (!maint_q_contains(q, class, id) || promoted_bypass_queue)
    }
    pub fn claim_microtag(l: &mut super::RamPortLedger, lane: usize) -> bool {
        if lane >= 4 || l.microtag[lane] {
            return false;
        }
        l.microtag[lane] = true;
        true
    }
    /// Data read claim; the identical `(line, sector)` shares
    /// the earlier read (spec 2.7), any other owner conflicts.
    pub fn claim_data_read(
        l: &mut super::RamPortLedger,
        bank: usize,
        line: u64,
        sector: usize,
    ) -> bool {
        if bank >= 128 {
            return false;
        }
        match l.data_read[bank] {
            None => {
                l.data_read[bank] = Some((line, sector));
                true
            }
            Some(owner) => owner == (line, sector),
        }
    }
    /// Data write claim; conflicts with a claimed read or an
    /// earlier write on the bank this cycle.
    pub fn claim_data_write(l: &mut super::RamPortLedger, bank: usize) -> bool {
        if bank >= 128 || l.data_write[bank] || l.data_read[bank].is_some() {
            return false;
        }
        l.data_write[bank] = true;
        true
    }

    /// Selected-byte overlay cover for a lookup: bit per scalar
    /// byte position or mapped lane whose byte the fresh
    /// Sbuffer view supplies.
    pub fn selected_cover(
        paddr: u64,
        size: u8,
        use_bank_map: bool,
        bank_map: &[DcacheBankByte; 16],
        fresh_mask: u64,
    ) -> u16 {
        let mut cover = 0u16;
        if use_bank_map {
            let mut n = 0usize;
            while n < 16 {
                if bank_map[n].present {
                    let off = n.wrapping_add(16usize.wrapping_mul(bank_map[n].bankaddr as usize));
                    if off < CACHE_BLK_SIZE && (fresh_mask.wrapping_shr(off as u32) & 1) != 0 {
                        cover |= 1u16.wrapping_shl(n as u32);
                    }
                }
                n += 1;
            }
        } else {
            let base = byte_offset(paddr);
            let mut i = 0usize;
            while i < size as usize && i < 8 {
                let off = base.wrapping_add(i);
                if off < CACHE_BLK_SIZE && (fresh_mask.wrapping_shr(off as u32) & 1) != 0 {
                    cover |= 1u16.wrapping_shl(i as u32);
                }
                i += 1;
            }
        }
        cover
    }

    /// True when every selected byte is overlay-covered, so a
    /// demand with no resident base can present from the
    /// registered payload alone.
    pub fn cover_complete(
        size: u8,
        use_bank_map: bool,
        bank_map: &[DcacheBankByte; 16],
        cover: u16,
    ) -> bool {
        if use_bank_map {
            let mut n = 0usize;
            let mut any = false;
            while n < 16 {
                if bank_map[n].present {
                    any = true;
                    if (cover.wrapping_shr(n as u32) & 1) == 0 {
                        return false;
                    }
                }
                n += 1;
            }
            any
        } else {
            size > 0
                && (size as usize) <= 8
                && cover & ((1u16.wrapping_shl(size as u32)).wrapping_sub(1))
                    == (1u16.wrapping_shl(size as u32)).wrapping_sub(1)
        }
    }

    /// Byte an absorbed store supplies at line offset `pos`,
    /// if it covers that offset.
    pub fn store_byte_at(st: &StoreToDCacheReq, pos: usize) -> Option<u8> {
        if st.use_bank_map && !is_zero_block(st) {
            let mut n = 0usize;
            while n < 16 {
                if st.bank_map[n].present
                    && n.wrapping_add(16usize.wrapping_mul(st.bank_map[n].bankaddr as usize))
                        == pos
                {
                    return Some(if st.cbo_type == CBO_ZERO {
                        0
                    } else {
                        st.beat_data[n]
                    });
                }
                n += 1;
            }
            None
        } else {
            let (off, sz, sd) = store_effect(st);
            if pos >= off && pos < off.wrapping_add(sz) {
                let i = pos.wrapping_sub(off);
                Some(if i < 8 {
                    (sd.wrapping_shr(i.wrapping_mul(8) as u32) & 0xFF) as u8
                } else {
                    0
                })
            } else {
                None
            }
        }
    }

    /// Merge one absorbed store (the rank-1 source) into a
    /// registered selected-byte payload. Only the selected
    /// bytes are touched; a store for another line, or one
    /// that does not absorb, leaves the payload unchanged.
    pub fn merge_store_selected(
        mut data: u64,
        mut beat: [u8; 16],
        mut cover: u16,
        paddr: u64,
        size: u8,
        use_bank_map: bool,
        bank_map: &[DcacheBankByte; 16],
        store: Option<StoreToDCacheReq>,
    ) -> (u64, [u8; 16], u16) {
        let st = match store {
            Some(st) if is_absorbable(&st) && line_addr_of(st.phys_addr) == line_addr_of(paddr) => st,
            _ => return (data, beat, cover),
        };
        // Byte the store supplies at each selected offset is
        // resolved by `store_byte_at` below.
        if use_bank_map {
            let mut n = 0usize;
            while n < 16 {
                if bank_map[n].present {
                    let off = n.wrapping_add(16usize.wrapping_mul(bank_map[n].bankaddr as usize));
                    if off < CACHE_BLK_SIZE {
                        if let Some(b) = store_byte_at(&st, off) {
                            beat[n] = b;
                            cover |= 1u16.wrapping_shl(n as u32);
                        }
                    }
                }
                n += 1;
            }
        }
        // The scalar data view rides beside the mapped beat
        // in the response, so it takes the same merge.
        let base = byte_offset(paddr);
        let mut i = 0usize;
        while i < size as usize && i < 8 {
            let off = base.wrapping_add(i);
            if off < CACHE_BLK_SIZE {
                if let Some(b) = store_byte_at(&st, off) {
                    data &= !(0xFFu64.wrapping_shl(i.wrapping_mul(8) as u32));
                    data |= (b as u64).wrapping_shl(i.wrapping_mul(8) as u32);
                    if !use_bank_map {
                        cover |= 1u16.wrapping_shl(i as u32);
                    }
                }
            }
            i += 1;
        }
        (data, beat, cover)
    }

    /// Replace the uncovered base bytes of a registered
    /// payload with a same-line staged refill line; overlay
    /// bytes (cover bits) keep precedence over the fill.
    pub fn refill_selected(
        mut data: u64,
        mut beat: [u8; 16],
        cover: u16,
        paddr: u64,
        size: u8,
        use_bank_map: bool,
        bank_map: &[DcacheBankByte; 16],
        line: &CacheLineBytes,
    ) -> (u64, [u8; 16]) {
        if use_bank_map {
            let fresh_beat = extract_beat_bytes(line, bank_map);
            let mut n = 0usize;
            while n < 16 {
                if (cover.wrapping_shr(n as u32) & 1) == 0 {
                    beat[n] = fresh_beat[n];
                }
                n += 1;
            }
        }
        let base = byte_offset(paddr);
        let mut i = 0usize;
        while i < size as usize && i < 8 {
            let pos = base.wrapping_add(i);
            // Overlay cover for this scalar byte: the scalar
            // cover bit, or a covered mapped lane naming it.
            let mut covered = !use_bank_map && (cover.wrapping_shr(i as u32) & 1) != 0;
            if use_bank_map {
                let mut n = 0usize;
                while n < 16 {
                    if bank_map[n].present
                        && n.wrapping_add(16usize.wrapping_mul(bank_map[n].bankaddr as usize))
                            == pos
                        && (cover.wrapping_shr(n as u32) & 1) != 0
                    {
                        covered = true;
                    }
                    n += 1;
                }
            }
            if !covered && pos < CACHE_BLK_SIZE {
                data &= !(0xFFu64.wrapping_shl(i.wrapping_mul(8) as u32));
                data |= (line[pos] as u64).wrapping_shl(i.wrapping_mul(8) as u32);
            }
            i += 1;
        }
        (data, beat)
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

    /// Source age of one selected position in a relay
    /// snapshot: 0 uncovered, 1 older recent-drain (expires
    /// at this cycle's edge), 2 newer recent-drain, 3 live
    /// Sbuffer entry or absorbed intake. Scalar byte `i`
    /// sits at bits `2i`, mapped lane `n` at bits `16 + 2n`.
    pub fn relay_ttl_at(ttl: u64, pos: usize) -> u64 {
        (ttl.wrapping_shr(pos.wrapping_mul(2) as u32)) & 3
    }

    pub fn relay_ttl_set(ttl: u64, pos: usize, age: u64) -> u64 {
        let sh = pos.wrapping_mul(2) as u32;
        (ttl & !(3u64.wrapping_shl(sh))) | (age.wrapping_shl(sh))
    }

    /// Capture the selected-byte relay snapshot for one
    /// demand entering WAIT_PL2 (or one independent demand
    /// issuing to PL2): exactly the `sbuf_fresh` bytes at
    /// the selected positions, each tagged with the age of
    /// its freshest source so drain expiry and drop can be
    /// maintained without the line-wide view. Returns
    /// `(data, beat, scalar_cover, beat_cover, ttl)`.
    #[allow(clippy::too_many_arguments)]
    pub fn relay_capture(
        paddr: u64,
        size: u8,
        use_bank_map: bool,
        bank_map: &[DcacheBankByte; 16],
        recent_drain: &[SbufEntry; 2],
        sbuf: &[SbufEntry],
        intake_store: Option<StoreToDCacheReq>,
    ) -> (u64, [u8; 16], u8, u16, u64) {
        let la = line_addr_of(paddr);
        let (fd, fm) = sbuf_fresh(la, recent_drain, sbuf, intake_store);
        let mut live_mask = 0u64;
        let mut i = 0;
        while i < sbuf.len() {
            let e = sbuf[i];
            if e.valid && e.line_addr == la {
                live_mask = e.line_mask;
                break;
            }
            i += 1;
        }
        let mut intake_mask = 0u64;
        if let Some(st) = intake_store {
            if is_absorbable(&st) && line_addr_of(st.phys_addr) == la {
                if st.use_bank_map && !is_zero_block(&st) {
                    intake_mask = bank_map_mask(&st.bank_map);
                } else {
                    let (off, sz, _) = store_effect(&st);
                    intake_mask = span_mask(off, sz);
                }
            }
        }
        let rd0 = if recent_drain[0].valid && recent_drain[0].line_addr == la {
            recent_drain[0].line_mask
        } else {
            0
        };
        let mut data = 0u64;
        let mut beat = DCACHE_BEAT_ZERO;
        let mut scalar_cover = 0u8;
        let mut beat_cover = 0u16;
        let mut ttl = 0u64;
        let base = byte_offset(paddr);
        let mut i = 0usize;
        while i < size as usize && i < 8 {
            let off = base.wrapping_add(i);
            if off < CACHE_BLK_SIZE && (fm.wrapping_shr(off as u32) & 1) != 0 {
                data |= (fd[off] as u64).wrapping_shl(i.wrapping_mul(8) as u32);
                scalar_cover |= 1u8.wrapping_shl(i as u32);
                let age = if ((live_mask | intake_mask).wrapping_shr(off as u32) & 1) != 0 {
                    3
                } else if (rd0.wrapping_shr(off as u32) & 1) != 0 {
                    2
                } else {
                    1
                };
                ttl = relay_ttl_set(ttl, i, age);
            }
            i += 1;
        }
        if use_bank_map {
            let mut n = 0usize;
            while n < 16 {
                if bank_map[n].present {
                    let off = n.wrapping_add(16usize.wrapping_mul(bank_map[n].bankaddr as usize));
                    if off < CACHE_BLK_SIZE && (fm.wrapping_shr(off as u32) & 1) != 0 {
                        beat[n] = fd[off];
                        beat_cover |= 1u16.wrapping_shl(n as u32);
                        let age =
                            if ((live_mask | intake_mask).wrapping_shr(off as u32) & 1) != 0 {
                                3
                            } else if (rd0.wrapping_shr(off as u32) & 1) != 0 {
                                2
                            } else {
                                1
                            };
                        ttl = relay_ttl_set(ttl, 8usize.wrapping_add(n), age);
                    }
                }
                n += 1;
            }
        }
        (data, beat, scalar_cover, beat_cover, ttl)
    }

    /// Merge one absorbed store into a relay snapshot at the
    /// selected positions (both scalar and mapped views),
    /// stamping covered positions with `age` (3 live, or 2
    /// when the entry it merged into drains this cycle).
    /// Relay uses the same merge for the rank-1 intake.
    #[allow(clippy::too_many_arguments)]
    pub fn relay_merge_store(
        mut data: u64,
        mut beat: [u8; 16],
        mut scalar_cover: u8,
        mut beat_cover: u16,
        mut ttl: u64,
        paddr: u64,
        size: u8,
        use_bank_map: bool,
        bank_map: &[DcacheBankByte; 16],
        store: Option<StoreToDCacheReq>,
        age: u64,
    ) -> (u64, [u8; 16], u8, u16, u64) {
        let st = match store {
            Some(st) if is_absorbable(&st) && line_addr_of(st.phys_addr) == line_addr_of(paddr) => {
                st
            }
            _ => return (data, beat, scalar_cover, beat_cover, ttl),
        };
        let base = byte_offset(paddr);
        let mut i = 0usize;
        while i < size as usize && i < 8 {
            let off = base.wrapping_add(i);
            if off < CACHE_BLK_SIZE {
                if let Some(b) = store_byte_at(&st, off) {
                    data &= !(0xFFu64.wrapping_shl(i.wrapping_mul(8) as u32));
                    data |= (b as u64).wrapping_shl(i.wrapping_mul(8) as u32);
                    scalar_cover |= 1u8.wrapping_shl(i as u32);
                    ttl = relay_ttl_set(ttl, i, age);
                }
            }
            i += 1;
        }
        if use_bank_map {
            let mut n = 0usize;
            while n < 16 {
                if bank_map[n].present {
                    let off = n.wrapping_add(16usize.wrapping_mul(bank_map[n].bankaddr as usize));
                    if off < CACHE_BLK_SIZE {
                        if let Some(b) = store_byte_at(&st, off) {
                            beat[n] = b;
                            beat_cover |= 1u16.wrapping_shl(n as u32);
                            ttl = relay_ttl_set(ttl, 8usize.wrapping_add(n), age);
                        }
                    }
                }
                n += 1;
            }
        }
        (data, beat, scalar_cover, beat_cover, ttl)
    }

    /// Age a relay snapshot across one cycle edge, mirroring
    /// the `recent_drain` shift register and the live-entry
    /// lifecycle: older recent bytes expire, newer recent
    /// bytes become older, live bytes persist unless the
    /// entry drains this cycle (they become the newer
    /// recent-drain form) or drops (every covered byte
    /// clears, recent forms included, as at commit).
    pub fn relay_age(
        data: u64,
        beat: [u8; 16],
        mut scalar_cover: u8,
        mut beat_cover: u16,
        ttl: u64,
        drain_same: bool,
        drop_same: bool,
    ) -> (u64, [u8; 16], u8, u16, u64) {
        if drop_same {
            return (data, beat, 0, 0, 0);
        }
        let mut next_ttl = 0u64;
        let mut pos = 0usize;
        while pos < 24 {
            let age = relay_ttl_at(ttl, pos);
            let next = match age {
                1 => 0,
                2 => 1,
                3 => {
                    if drain_same {
                        2
                    } else {
                        3
                    }
                }
                _ => 0,
            };
            if next == 0 && age != 0 {
                if pos < 8 {
                    scalar_cover &= !(1u8.wrapping_shl(pos as u32));
                } else {
                    beat_cover &= !(1u16.wrapping_shl(pos.wrapping_sub(8) as u32));
                }
            }
            next_ttl = relay_ttl_set(next_ttl, pos, next);
            pos += 1;
        }
        (data, beat, scalar_cover, beat_cover, next_ttl)
    }

    /// Overlay a PL2 relay payload with a relay snapshot:
    /// the `overlay_payload` / `overlay_beat_bytes` result
    /// for the demand's own selection, from selected bytes
    /// only. Bytes past `size` clear, as in `overlay_payload`.
    #[allow(clippy::too_many_arguments)]
    pub fn relay_overlay(
        payload: u64,
        beat_payload: [u8; 16],
        size: u8,
        use_bank_map: bool,
        snap_data: u64,
        snap_beat: [u8; 16],
        scalar_cover: u8,
        beat_cover: u16,
    ) -> (u64, [u8; 16]) {
        let mut data = 0u64;
        let mut i = 0usize;
        while i < size as usize && i < 8 {
            let b = if (scalar_cover.wrapping_shr(i as u32) & 1) != 0 {
                (snap_data.wrapping_shr(i.wrapping_mul(8) as u32) & 0xFF) as u8
            } else {
                (payload.wrapping_shr(i.wrapping_mul(8) as u32) & 0xFF) as u8
            };
            data |= (b as u64).wrapping_shl(i.wrapping_mul(8) as u32);
            i += 1;
        }
        // Unmapped lanes relay the PL2 beat byte unchanged,
        // exactly as `overlay_beat_bytes`.
        let mut beat = if use_bank_map {
            beat_payload
        } else {
            DCACHE_BEAT_ZERO
        };
        if use_bank_map {
            let mut n = 0usize;
            while n < 16 {
                if (beat_cover.wrapping_shr(n as u32) & 1) != 0 {
                    beat[n] = snap_beat[n];
                }
                n += 1;
            }
        }
        (data, beat)
    }
}

#[cl_component]
pub struct L1DCacheCL<
    const NUM_SETS: usize = 64,
    const ASSOC: usize = 8,
    const N_RD: usize = DCACHE_READ_PORTS,
    const RESP_DEPTH: usize = RESPONSE_BUFFER_DEPTH,
    const NUM_SBUF: usize = L1D_NUM_SBUF_LINES,
    // Tag RAM rows per bank (spec 2.1): `NUM_SETS / 2`. A
    // derived array dimension cannot be spelled in const
    // generics, so it is an explicit parameter with the
    // production default, as in PL2/ICache bank geometry;
    // `construct` refuses `TAG_ROWS * 2 != NUM_SETS`.
    const TAG_ROWS: usize = 32,
> {
    // Tag/data RAM arrays (never dirty — I1) + tree-PLRU bits.
    // Shared valid bits in registers (spec 2.1): one per
    // (set, way), read by every replica.
    #[state(default = [[false; ASSOC]; NUM_SETS])]
    pub state_tag_valid: [[bool; ASSOC]; NUM_SETS],
    /// Per-load-lane tag replicas (spec 2.1):
    /// `[lane][bank = set[0]][row = set >> 1][way]`, one row
    /// holding all tags of a set. Distinct storage per lane;
    /// a fill publication writes every replica (spec 3.4).
    #[state(default = [[[[0; ASSOC]; TAG_ROWS]; 2]; N_RD])]
    pub state_tag_lane: [[[[u64; ASSOC]; TAG_ROWS]; 2]; N_RD],
    /// Maintenance tag replica (spec 2.1): physical lookups,
    /// drains, fills, commands and snoops read this copy,
    /// never a lane replica.
    #[state(default = [[[0; ASSOC]; TAG_ROWS]; 2])]
    pub state_tag_maint: [[[u64; ASSOC]; TAG_ROWS]; 2],
    /// Data RAM banks (spec 2.1): `ASSOC x SectorsPerLine`
    /// banks indexed `[group][slice][row = set]`, each row one
    /// 16-byte sector, under the `pure::bank_id` mapping
    /// (`group = bank >> 2`, `slice = bank & 3`).
    #[state(default = [[[L1D_SECTOR_ZERO; NUM_SETS]; L1D_SECTORS_PER_LINE]; ASSOC])]
    pub state_data_bank:
        [[[L1dSectorBytes; NUM_SETS]; L1D_SECTORS_PER_LINE]; ASSOC],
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
    #[state(default = [RespEntry { chan: 0, tid: 0, key: 0, is_frag1: false, data: 0, beat_data: DCACHE_BEAT_ZERO, exok: false, fault: 0, cflow_hint: 0, retry: false, age: 0 }; RESP_DEPTH])]
    state_fifo_data: [RespEntry; RESP_DEPTH],
    #[state(default = 0)]
    pub state_fifo_head: usize,
    #[state(default = 0)]
    pub state_fifo_count: usize,
    /// Independent store-result storage (spec 2.5): store
    /// results never share load-result storage, so a stalled
    /// store channel cannot consume load capacity and a full
    /// load pool cannot refuse a store result.
    #[state(default = [RespEntry { chan: 0, tid: 0, key: 0, is_frag1: false, data: 0, beat_data: DCACHE_BEAT_ZERO, exok: false, fault: 0, cflow_hint: 0, retry: false, age: 0 }; L1D_STORE_RESP_DEPTH])]
    state_store_fifo_data: [RespEntry; L1D_STORE_RESP_DEPTH],
    #[state(default = 0)]
    pub state_store_fifo_count: usize,

    #[state(default = [0; L1D_EVICT_Q_DEPTH])]
    state_evict_data: [u64; L1D_EVICT_Q_DEPTH],
    /// Snoop identity per queued notice (parallel to
    /// `state_evict_data`); `RELEASE_ID_NONE` for a plain
    /// departure.
    #[state(default = [RELEASE_ID_NONE; L1D_EVICT_Q_DEPTH])]
    state_evict_id: [u16; L1D_EVICT_Q_DEPTH],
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

    // Backpressured intake holds (I10 zero-drop).
    #[state(default = [BypassEntry { valid: false, tid: 0, idx: 0, is_frag1: false }; L1D_BYPASS_DEPTH])]
    state_bypass: [BypassEntry; L1D_BYPASS_DEPTH],
    #[state(default = [RELAY_SNAP_EMPTY; L1D_RELAY_SNAP_DEPTH])]
    state_relay_snap: [RelaySnapEntry; L1D_RELAY_SNAP_DEPTH],

    // Paired VA/PA load path (I2): per-lane microtag replicas with
    // shared prediction-valid bits (spec 2.9), fixed lane pipeline
    // (spec 2.4) and the response pool (spec 2.5).
    #[state(default = [[[0; ASSOC]; NUM_SETS]; N_RD])]
    pub state_microtag: [[[u8; ASSOC]; NUM_SETS]; N_RD],
    #[state(default = [[false; ASSOC]; NUM_SETS])]
    pub state_microtag_valid: [[bool; ASSOC]; NUM_SETS],
    /// RAM port activity counters (spec 2.1/2.7): probe state,
    /// testbench-visible only, never read by design logic.
    #[probe(state, layer = "perf", default = L1D_RAM_PERF_ZERO)]
    pub state_ram_perf: ProbeState<L1dRamPerf>,
    #[state(default = [[PAIRED_SLOT_EMPTY; L1D_PAIRED_STAGES]; N_RD])]
    pub state_paired_pipe: [[PairedSlot; L1D_PAIRED_STAGES]; N_RD],
    #[state(default = [PAIRED_DEMAND_EMPTY; RESP_DEPTH])]
    pub state_paired_pool: [PairedDemand; RESP_DEPTH],
    /// Host patch generation: a registered pool payload is
    /// valid only for the generation it was computed in, so a
    /// host-side line update between computation and
    /// presentation forces the full lookup path.
    #[state(default = 0)]
    state_patch_gen: u32,
    #[state(default = 0)]
    pub state_paired_stamp: u64,
    /// Next speculative-offer generation per lane (PL2 spec 1.1
    /// identity); increments per offer so a resolution can never
    /// alias a later capture on the lane.
    #[state(default = [0; N_RD])]
    pub state_spec_gen: [u32; N_RD],
    #[state(default = [None; N_RD])]
    state_held_load: [Option<LoadToDCacheReq>; N_RD],
    /// Eligible losses (bank or PL2-demand budget) per held
    /// independent PA read; at `L1D_MAX_DEFERRALS` the read gains
    /// priority (spec 3.8).
    #[state(default = [0; N_RD])]
    state_held_load_defer: [u8; N_RD],
    /// Eligible losses per Sbuffer entry while a drain waits for
    /// the PL2 store port; at `L1D_MAX_DEFERRALS` the drain gains
    /// priority over maintenance (spec 3.8).
    #[state(default = [0; NUM_SBUF])]
    state_sbuf_defer: [u8; NUM_SBUF],
    /// Eligible bank losses per pending fill while its
    /// publication waits for a promoted pool entry or drain
    /// (spec 0.2/3.8); at `L1D_MAX_DEFERRALS` the fill is
    /// promoted and younger fast grants yield its banks.
    #[state(default = 0)]
    state_fill_defer: u8,
    /// Pending maintenance-replica publication (spec
    /// 0.2/2.8); see `MaintPubSlot`.
    #[state(default = MAINT_PUB_EMPTY)]
    pub state_maint_pub: MaintPubSlot,
    /// Maintenance-port queues (spec 3.8/4.3), one FIFO per
    /// tag bank in contender arrival order; only the head
    /// (or a prerequisite/aged bypass) claims the bank in a
    /// cycle. Design state, testbench-visible for progress
    /// checks; the head identity is the arbitration state.
    #[state(default = [MAINT_Q_EMPTY; 2])]
    pub state_maint_q: [MaintQueue; 2],
    /// Maintenance-port losses for the single-slot command
    /// and snoop contenders (spec 3.8 aging); independent
    /// reads, drains, fills and pool entries age on their
    /// existing deferral counters.
    #[state(default = 0)]
    state_maint_defer_store: u8,
    #[state(default = 0)]
    state_maint_defer_ctrl: u8,
    #[state(default = 0)]
    state_maint_defer_snoop: u8,
    /// Data-bank 1RW overlap count (spec 0.2), folded from
    /// the per-cycle delta. Tag-replica publication is not
    /// counted here: the staged-fill slot owns its way from
    /// victim selection through publication (spec 2.3/2.8)
    /// and replica write timing is structural, not an
    /// arbitration grant.
    #[probe(state, layer = "debug", default = 0)]
    pub state_data_1rw_violations: ratchet::ProbeState<u64>,
    /// Drain-selected but PL2-unaccepted entries (spec 3.10
    /// stalled drain): set when the selected drain loses the
    /// store port, cleared on drain, drop or reallocation. A
    /// snoop waits only for such a prerequisite drain; an
    /// unsent buffered store follows the snoop.
    #[state(default = [false; NUM_SBUF])]
    pub state_sbuf_attempted: [bool; NUM_SBUF],
    #[state(default = None)]
    state_held_store: Option<StoreToDCacheReq>,
    /// Held PL2 load responses, up to the spec 1.10 intake
    /// width R per cycle; relayed in arrival order.
    #[state(default = [None; N_RD])]
    state_held_pl2_load_resp: [Option<L1DPL2LoadResp>; N_RD],
    #[state(default = None)]
    state_held_pl2_store_resp: Option<L1DPL2StoreResp>,
    #[state(default = None)]
    state_held_ctrl_cmd: Option<CacheCtrlCmd>,

    // PL2 snoop slot + acknowledgment queue (spec 1.18/2.6).
    #[state(default = SNOOP_SLOT_EMPTY)]
    pub state_snoop: SnoopSlot,
    #[state(default = [SNOOP_INV_ACK_EMPTY; L1D_SNOOP_ACK_Q_DEPTH])]
    state_snoop_ack_data: [SnoopInvAck; L1D_SNOOP_ACK_Q_DEPTH],
    #[state(default = 0)]
    state_snoop_ack_head: usize,
    #[state(default = 0)]
    pub state_snoop_ack_count: usize,
    /// Per-ack count of `evict_notify` transfers still owed
    /// before that ack may emit (spec 3.10: a resident snoop
    /// ack waits for CacheCtrl to accept its departure
    /// notice). Parallel to the ack queue, same head/count;
    /// each notice transfer decrements every queued wait.
    #[state(default = [0; L1D_SNOOP_ACK_Q_DEPTH])]
    state_snoop_ack_wait: [usize; L1D_SNOOP_ACK_Q_DEPTH],

    // Layer-1 intake pending buffers (`vis = bypass` -> visible in `up_process`).
    #[pending(vis = bypass)]
    pending_load_req: [PendingBatch<LoadToDCacheReq, 1>; N_RD],
    #[pending(vis = bypass)]
    pending_store_req: Pending<StoreToDCacheReq>,
    #[pending(vis = bypass)]
    pending_pl2_load_resp: PendingBatch<L1DPL2LoadResp, N_RD>,
    #[pending(vis = bypass)]
    pending_pl2_store_resp: Pending<L1DPL2StoreResp>,
    #[pending(vis = bypass)]
    pending_refill: Pending<PL2RefillPush>,
    #[pending(vis = bypass)]
    pending_ctrl_cmd: Pending<CacheCtrlCmd>,
    #[pending(vis = bypass)]
    pending_paired_prologue: PendingBatch<PairedLoadPrologue, N_RD>,
    #[pending(vis = bypass)]
    pending_paired_cont: PendingBatch<PairedLoadContinuation, N_RD>,
    #[pending(vis = bypass)]
    pending_snoop_req: Pending<SnoopInvReq>,

    // Staged commit delta.
    #[pending]
    next_step: Pending<L1DStepDelta<N_RD, RESP_DEPTH, NUM_SBUF>>,

    // Caller outputs.
    #[caller]
    pub lsq_dcache_load_resp: Caller<LoadDCacheResp, ()>,
    #[caller]
    pub lsq_dcache_store_resp: Caller<StoreDCacheResp, ()>,
    #[caller]
    pub l1d_pl2_load_req: Caller<L1DPL2LoadReq, ()>,
    /// PL2 spec 1.1 `pl2_lookup` offer; the return is the fixed
    /// C1 capture bit `pl2_lookup_taken`.
    #[caller]
    pub pl2_lookup: Caller<Pl2LookupOffer, bool>,
    /// PL2 spec 1.1 `pl2_resolve` C3 fixed slot per capture.
    #[caller]
    pub pl2_resolve: Caller<Pl2Resolve, ()>,
    #[caller]
    pub l1d_pl2_store_req: Caller<L1DPL2StoreReq, ()>,
    #[caller]
    pub cache_ctrl_ack: Caller<CacheCtrlAck, ()>,
    #[caller]
    pub evict_notify: Caller<EvictNotify, ()>,
    /// Spec 1.3 status slot (paired form of the probe
    /// response port).
    #[caller]
    pub lsq_dcache_paired_status: Caller<PairedLoadStatus, ()>,
    /// Spec 1.6 load response echo (paired form, tid/cflow key).
    #[caller]
    pub lsq_dcache_paired_load_resp: Caller<PairedLoadResp, ()>,
    /// Spec 1.18 snoop acknowledgment to PL2.
    #[caller]
    pub snoop_inv_ack: Caller<SnoopInvAck, ()>,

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
        const TAG_ROWS: usize,
    > L1DCacheCL<NUM_SETS, ASSOC, N_RD, RESP_DEPTH, NUM_SBUF, TAG_ROWS>
{
    pub fn construct() -> Self {
        assert!(
            NUM_SETS.is_power_of_two() && NUM_SETS >= 2,
            "L1DCacheCL: NUM_SETS must be pow2 and at least two (spec 7.1)"
        );
        assert!(
            ASSOC.is_power_of_two() && ASSOC >= 2,
            "L1DCacheCL: ASSOC must be pow2 and at least two (spec 7.1)"
        );
        assert!(
            NUM_SBUF.is_power_of_two(),
            "L1DCacheCL: NUM_SBUF must be pow2"
        );
        assert!(
            ASSOC <= L1D_PAIRED_TAG_ROW_WAYS,
            "L1DCacheCL: ASSOC exceeds the paired tag-row snapshot width"
        );
        assert!(
            NUM_SBUF <= 32,
            "L1DCacheCL: NUM_SBUF exceeds the paired CAM match width"
        );
        assert!(
            NUM_SETS * CACHE_BLK_SIZE <= 4096,
            "L1DCacheCL: no-alias VIPT violated (I2): NUM_SETS*64={} > 4096",
            NUM_SETS * CACHE_BLK_SIZE
        );
        assert!(
            N_RD >= 1,
            "L1DCacheCL: load width must be positive (spec 7.1)"
        );
        assert!(
            RESP_DEPTH >= N_RD * 4,
            "L1DCacheCL: RESP_DEPTH must hold at least R x 4 entries (spec 7.1)"
        );
        assert!(
            ASSOC <= 32,
            "L1DCacheCL: ASSOC exceeds the bank claim mask width"
        );
        assert!(
            RESP_DEPTH <= 256,
            "L1DCacheCL: RESP_DEPTH exceeds the pool rank width"
        );
        assert!(
            N_RD * 2 <= L1D_TOUCH_CAP,
            "L1DCacheCL: N_RD too wide for touch staging"
        );
        // Last, so the pre-existing geometry rejections above
        // keep their exact panic identity for invalid configs
        // that also leave TAG_ROWS at its production default.
        assert!(
            TAG_ROWS * 2 == NUM_SETS,
            "L1DCacheCL: TAG_ROWS must be NUM_SETS / 2 (spec 2.1 tag banks)"
        );
        let index_bits = NUM_SETS.trailing_zeros();
        let assoc_levels = ASSOC.trailing_zeros() as usize;
        let sbuf_levels = NUM_SBUF.trailing_zeros() as usize;
        Self::cl_new(index_bits, assoc_levels, sbuf_levels)
    }

    /// §1.16 host-side per-byte-lane freshest view of `line_addr`
    /// `(line_data, byte_cover_mask)` for out-of-band I-fill / MMU PTW reads.
    /// Read-only (no PLRU touch, no state mutation).
    pub fn peek_line(&self, line_addr: u64) -> Option<(CacheLineBytes, u64)> {
        self.peek_line_in_space(0, line_addr)
    }
    /// `peek_line` in one CHI address space (PL2 spec section 0).
    pub fn peek_line_in_space(
        &self,
        space: u8,
        line_addr: u64,
    ) -> Option<(CacheLineBytes, u64)> {
        let la = pure::key_addr(space, pure::line_addr_of(line_addr));
        let index = pure::extract_index(la, NUM_SETS);
        let tg = pure::extract_tag(la, self.index_bits);
        let mut arr_line: Option<CacheLineBytes> = None;
        for w in 0..ASSOC {
            if self.state_tag_valid[index][w]
                && self.state_tag_maint[pure::tag_bank(index)][pure::tag_row(index)][w] == tg
            {
                // Assemble the line from its four sector banks.
                let mut line = CACHE_LINE_ZERO;
                for sec in 0..L1D_SECTORS_PER_LINE {
                    let g = pure::data_group(index, w, sec, NUM_SETS, ASSOC);
                    let sl = pure::data_slice(index, w, sec, NUM_SETS, ASSOC);
                    line[sec * L1D_SECTOR_BYTES..(sec + 1) * L1D_SECTOR_BYTES]
                        .copy_from_slice(&self.state_data_bank[g][sl][index]);
                }
                arr_line = Some(line);
                break;
            }
        }
        let (fd, fm) = pure::sbuf_fresh(la, &self.state_recent_drain, &self.state_sbuf, self.state_held_store);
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
        self.patch_word_in_space(0, paddr, val)
    }
    /// `patch_word` in one CHI address space (PL2 spec section 0).
    pub fn patch_word_in_space(&mut self, space: u8, paddr: u64, val: u64) {
        self.state_patch_gen = self.state_patch_gen.wrapping_add(1);
        let pa = pure::key_addr(space, paddr & !0x7u64);
        let la = pure::line_addr_of(pa);
        let off = pure::byte_offset(pa);
        let index = pure::extract_index(la, NUM_SETS);
        let tg = pure::extract_tag(la, self.index_bits);
        let bytes = val.to_le_bytes();
        for w in 0..ASSOC {
            if self.state_tag_valid[index][w]
                && self.state_tag_maint[pure::tag_bank(index)][pure::tag_row(index)][w] == tg
            {
                // An 8-byte aligned word lies in one sector bank.
                let sec = off / L1D_SECTOR_BYTES;
                let within = off % L1D_SECTOR_BYTES;
                let g = pure::data_group(index, w, sec, NUM_SETS, ASSOC);
                let sl = pure::data_slice(index, w, sec, NUM_SETS, ASSOC);
                self.state_data_bank[g][sl][index][within..within + 8]
                    .copy_from_slice(&bytes);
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
        const TAG_ROWS: usize,
    > L1DCacheCL<NUM_SETS, ASSOC, N_RD, RESP_DEPTH, NUM_SBUF, TAG_ROWS>
{
    /// Maintenance replica tag for `(set, way)` (spec 2.1).
    fn maint_tag(&self, set: usize, way: usize) -> u64 {
        self.state_tag_maint[pure::tag_bank(set)][pure::tag_row(set)][way]
    }
    /// Load-lane replica tag for `(lane, set, way)` (spec 2.1).
    fn lane_tag(&self, lane: usize, set: usize, way: usize) -> u64 {
        self.state_tag_lane[lane][pure::tag_bank(set)][pure::tag_row(set)][way]
    }
    /// One data sector row for `(set, way, sector)` from its
    /// RAM bank (spec 2.1).
    fn data_sector(&self, set: usize, way: usize, sector: usize) -> L1dSectorBytes {
        let g = pure::data_group(set, way, sector, NUM_SETS, ASSOC);
        let sl = pure::data_slice(set, way, sector, NUM_SETS, ASSOC);
        self.state_data_bank[g][sl][set]
    }
    /// Assemble a resident line from its four sector banks.
    /// Callers that model a demand read claim only the
    /// requested sectors in the port ledger (spec 2.1/2.7);
    /// assembly itself is the selected-byte mux behind the
    /// claimed banks.
    fn data_line(&self, set: usize, way: usize) -> CacheLineBytes {
        let mut line = CACHE_LINE_ZERO;
        let mut sec = 0usize;
        while sec < L1D_SECTORS_PER_LINE {
            let bytes = self.data_sector(set, way, sec);
            let mut i = 0usize;
            while i < L1D_SECTOR_BYTES {
                line[sec * L1D_SECTOR_BYTES + i] = bytes[i];
                i += 1;
            }
            sec += 1;
        }
        line
    }

    /// Free held slots for PL2 load responses (spec 1.10
    /// intake width R): intake refuses beyond held capacity,
    /// so an accepted response is never dropped.
    fn held_pl2_load_free_slots(&self) -> usize {
        let mut free = 0usize;
        let mut i = 0;
        while i < N_RD {
            if self.state_held_pl2_load_resp[i].is_none() {
                free = free.wrapping_add(1);
            }
            i += 1;
        }
        free
    }

    /// Live paired response-pool reservations (spec 2.5): pipeline
    /// slots still holding a reservation plus pool demands.
    fn paired_reservations(&self) -> usize {
        let mut n = 0usize;
        let mut lane = 0;
        while lane < N_RD {
            let mut st = 0;
            while st < L1D_PAIRED_STAGES {
                if self.state_paired_pipe[lane][st].valid
                    && self.state_paired_pipe[lane][st].reserved
                {
                    n = n.wrapping_add(1);
                }
                st += 1;
            }
            lane += 1;
        }
        let mut i = 0;
        while i < RESP_DEPTH {
            if self.state_paired_pool[i].valid {
                n = n.wrapping_add(1);
            }
            i += 1;
        }
        n
    }

    /// Spec 3.1 physical demand lookup: staged fill first, then a
    /// valid resident way with equal physical tag; Sbuffer
    /// coverage is reported separately and never sets `hit`.
    fn lookup_line(
        &self,
        paddr: u64,
        size: u8,
        use_bank_map: bool,
        bank_map: &[DcacheBankByte; 16],
        refill: Option<PL2RefillPush>,
        refill_suppress: bool,
        refill_victim_way: usize,
        intake_store: Option<StoreToDCacheReq>,
        ledger: &mut RamPortLedger,
        perf: &mut L1dRamPerf,
    ) -> LookupRes {
        let la = pure::line_addr_of(paddr);
        let mut res = LookupRes {
            hit: false,
            hit_way_valid: false,
            hit_way: 0,
            staged_hit: false,
            sbuf_cover: false,
            base_line: CACHE_LINE_ZERO,
            fresh_data: CACHE_LINE_ZERO,
            fresh_mask: 0,
        };
        if let Some(rf) = refill {
            if !refill_suppress && pure::line_addr_of(rf.line_addr) == la {
                res.hit = true;
                res.staged_hit = true;
                res.hit_way_valid = true;
                res.hit_way = refill_victim_way;
                res.base_line = rf.line_data;
            }
        }
        let index = pure::extract_index(paddr, NUM_SETS);
        if !res.hit {
            // Resident scan reads the maintenance replica; a
            // staged hit reads no tag RAM (spec 2.3 precedence).
            perf.tag_maint_reads = perf.tag_maint_reads.wrapping_add(1);
            if !pure::claim_tag_maint(ledger, index) {
                perf.ram_port_conflicts = perf.ram_port_conflicts.wrapping_add(1);
            }
            let tg = pure::extract_tag(paddr, self.index_bits);
            let mut w = 0;
            while w < ASSOC {
                if self.state_tag_valid[index][w] && self.maint_tag(index, w) == tg {
                    res.hit = true;
                    res.hit_way_valid = true;
                    res.hit_way = w;
                    res.base_line = self.data_line(index, w);
                    break;
                }
                w += 1;
            }
        }
        // Paired lookup keeps HEAD classification/timing: recent-drain
        // bytes reach a paired demand via the PL2 relay overlay, not
        // via sbuf_cover here, so this call takes an empty set.
        let (fd, fm) = pure::sbuf_fresh(la, &[SBUF_ENTRY_EMPTY; 2], &self.state_sbuf, intake_store);
        res.fresh_data = fd;
        res.fresh_mask = fm;
        let span = if use_bank_map {
            pure::bank_map_mask(bank_map)
        } else {
            pure::span_mask(pure::byte_offset(paddr), size as usize)
        };
        res.sbuf_cover = span != 0 && (fm & span) == span;
        res
    }

    /// Selected-byte payload and overlay cover from one
    /// physical lookup: the registered form a local pool
    /// demand carries into its presentation cycle.
    fn payload_from_lookup(
        &self,
        paddr: u64,
        size: u8,
        use_bank_map: bool,
        bank_map: &[DcacheBankByte; 16],
        lk: &LookupRes,
    ) -> (u64, [u8; 16], u16) {
        let fresh = pure::overlay_lines(&lk.base_line, &lk.fresh_data, lk.fresh_mask);
        let data = pure::extract_bytes(&fresh, pure::byte_offset(paddr), size as usize);
        let beat = if use_bank_map {
            pure::extract_beat_bytes(&fresh, bank_map)
        } else {
            DCACHE_BEAT_ZERO
        };
        let cover = pure::selected_cover(paddr, size, use_bank_map, bank_map, lk.fresh_mask);
        (data, beat, cover)
    }

    /// Capture a relay snapshot from committed state plus
    /// this cycle's absorbing intake (the cycle view at WAIT
    /// entry / independent issue; the maintenance pass ages
    /// it across the same edge).
    fn relay_capture_snap(
        &self,
        paddr: u64,
        size: u8,
        use_bank_map: bool,
        bank_map: &[DcacheBankByte; 16],
        intake_store: Option<StoreToDCacheReq>,
    ) -> (u64, [u8; 16], u8, u16, u64) {
        pure::relay_capture(
            paddr,
            size,
            use_bank_map,
            bank_map,
            &self.state_recent_drain,
            &self.state_sbuf,
            intake_store,
        )
    }

    /// Allocate an independent relay snapshot if a slot is
    /// free; a full table leaves the demand to the relay
    /// fallback and never backpressures issue.
    fn relay_snap_alloc(
        &self,
        table: &mut [RelaySnapEntry; L1D_RELAY_SNAP_DEPTH],
        req: &LoadToDCacheReq,
        intake_store: Option<StoreToDCacheReq>,
    ) {
        let mut i = 0usize;
        while i < L1D_RELAY_SNAP_DEPTH {
            if !table[i].valid {
                let (data, beat_data, scalar_cover, beat_cover, relay_ttl) = self
                    .relay_capture_snap(
                        req.paddr,
                        req.size,
                        req.use_bank_map,
                        &req.bank_map,
                        intake_store,
                    );
                table[i] = RelaySnapEntry {
                    valid: true,
                    tid: req.tid,
                    idx: req.idx,
                    is_frag1: req.is_frag1,
                    paddr: req.paddr,
                    size: req.size,
                    use_bank_map: req.use_bank_map,
                    bank_map: req.bank_map,
                    data,
                    beat_data,
                    scalar_cover,
                    beat_cover,
                    relay_ttl,
                    patch_gen: self.state_patch_gen,
                };
                return;
            }
            i += 1;
        }
    }

    /// True when this cycle's staged commits can change the
    /// lookup outcome or bytes behind a registered payload
    /// for `la`, so the payload must not survive the edge:
    /// a snoop or invalidation of the line, an Sbuffer drop
    /// of the line, a drain that removes the only cover, or
    /// a refill that installs the line or evicts its way.
    /// A drain of a resident hit keeps the payload: the
    /// drain merge writes the same overlay bytes into the
    /// resident line the payload already selected.
    #[allow(clippy::too_many_arguments)]
    fn payload_commit_touch(
        &self,
        la: u64,
        hit: bool,
        staged: bool,
        way_valid: bool,
        way: usize,
        snoop_line: Option<u64>,
        invals: &[InvalOp; 4],
        inval_count: usize,
        sbuf_drop_idx: [Option<usize>; 2],
        sbuf_drain: Option<DrainOp>,
        refill_commit: Option<StagedFillSlot>,
    ) -> bool {
        if snoop_line == Some(la) {
            return true;
        }
        let mut ii = 0usize;
        while ii < inval_count {
            let iv = invals[ii];
            if pure::line_addr_from(self.maint_tag(iv.index, iv.way), iv.index, self.index_bits)
                == la
            {
                return true;
            }
            ii += 1;
        }
        let mut di = 0usize;
        while di < 2 {
            if let Some(drop_i) = sbuf_drop_idx[di] {
                if self.state_sbuf[drop_i].line_addr == la {
                    return true;
                }
            }
            di += 1;
        }
        if let Some(dr) = sbuf_drain {
            if !hit && self.state_sbuf[dr.entry_idx].line_addr == la {
                return true;
            }
        }
        if let Some(rc) = refill_commit {
            if rc.line_addr == la {
                return true;
            }
            if hit
                && !staged
                && way_valid
                && pure::extract_index(rc.line_addr, NUM_SETS)
                    == pure::extract_index(la, NUM_SETS)
                && rc.way == way
            {
                return true;
            }
        }
        false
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

    /// Spec 1.4 lane reservation: a lane is reserved from
    /// the prologue acceptance edge through its C3 status
    /// slot, the last pipeline stage. Same-cycle
    /// presentation of both forms on one lane is the LSQ
    /// joint-acceptance obligation (spec 3.3); the guard
    /// cannot peek a pending prologue payload. The demand
    /// reservation of spec 2.5 is pool state, not lane
    /// state, and does not reserve the lane after C3; the
    /// shared R response budget still applies at emission.
    fn indep_lane_reserved(&self, lane: usize) -> bool {
        if lane >= N_RD {
            return true;
        }
        let mut st = 0;
        while st < L1D_PAIRED_STAGES {
            if self.state_paired_pipe[lane][st].valid {
                return true;
            }
            st += 1;
        }
        false
    }

    // Spec 1.4 independent PA read ready, per lane: the
    // lane is unreserved (no live paired slot), its held
    // slot is free and the response FIFO has room. The
    // held slot is partitioned by lane, so one lane holds
    // at most one independent demand and per-lane ready
    // needs no shared-resource arbitration. Ready low is
    // the refusal; it creates no state or response
    // (spec 0.3).
    #[callee(family, rdy = lane < N_RD && !self.indep_lane_reserved(lane) && self.pending_load_req[lane].is_empty() && self.state_held_load[lane].is_none() && self.state_fifo_count < RESP_DEPTH, vis = bypass)]
    pub fn lsq_dcache_load_pa_req(&mut self, lane: usize, mut msg: LoadToDCacheReq) {
        assert!(
            msg.lane == lane,
            "L1D: independent PA read lane field {} does not name its port lane {}",
            msg.lane,
            lane
        );
        assert!(msg.space <= 1, "L1D: CHI space above NS width");
        msg.paddr = pure::key_addr(msg.space, msg.paddr);
        self.pending_load_req[lane].push(msg);
    }

    #[callee(rdy = !self.pending_store_req.valid() && self.state_held_store.is_none() && self.state_store_fifo_count + 1 < L1D_STORE_RESP_DEPTH && self.evict_room(2), vis = bypass)]
    pub fn lsq_dcache_store_pa_req(&mut self, mut msg: StoreToDCacheReq) {
        assert!(msg.space <= 1, "L1D: CHI space above NS width");
        msg.phys_addr = pure::key_addr(msg.space, msg.phys_addr);
        self.pending_store_req.set(msg);
    }

    /// Undrained-store probe (freshness for PL2 ICache/MMU/PTE
    /// service): the Sbuffer entry, held store and same-cycle store
    /// intake bytes for `line_addr`, youngest last. Resident array
    /// bytes never ride the probe: the PL2 line can be younger.
    /// Combinational read of committed state plus bypass intake;
    /// the caller (PL2 service emission / A/D CAS) is the
    /// serialization point.
    #[callee]
    pub fn undrained_probe(&self, line_addr: u64) -> UndrainedProbeResp {
        let la = pure::line_addr_of(line_addr);
        let (mut data, mut cover) =
            pure::sbuf_fresh(la, &[SBUF_ENTRY_EMPTY; 2], &self.state_sbuf, self.state_held_store);
        if self.pending_store_req.valid() {
            let intake = self.pending_store_req.peek();
            let (d2, m2) = pure::sbuf_fresh(la, &[SBUF_ENTRY_EMPTY; 2], &[], Some(intake));
            data = pure::overlay_lines(&data, &d2, m2);
            cover |= m2;
        }
        UndrainedProbeResp { data, cover }
    }

    /// Spec 1.1 paired VA prologue (C0). One prologue per lane
    /// per cycle is a sender obligation (the lane is the port
    /// index); a duplicate lane in one cycle is a protocol error.
    // Spec 3.3 joint acceptance, L1D side: a demand reservation
    // must be free and no required tag update may be in flight
    // (spec 3.8; conservatively any pending refill or CacheCtrl
    // command, not only a same-set one). The continuation and
    // status slots are structural (the lane pipeline advances
    // every cycle) and the DTLB grant is the LSQ/MMU side of the
    // joint acceptance (LSQ-owned PA, ADR-0010). A refusal creates
    // no state or response (spec 0.3).
    #[callee(rdy = self.pending_paired_prologue.len() < N_RD
        && self.paired_reservations().wrapping_add(self.pending_paired_prologue.len()) < RESP_DEPTH
        && !self.pending_refill.valid()
        && !self.state_maint_pub.valid
        && !self.pending_ctrl_cmd.valid()
        && self.state_held_ctrl_cmd.is_none(), vis = bypass)]
    pub fn lsq_dcache_paired_prologue(&mut self, msg: PairedLoadPrologue) {
        self.pending_paired_prologue.push(msg);
    }

    /// Spec 1.4 paired PA continuation (C1, reserved lane, no
    /// ready in the spec): always accepted into the cycle batch;
    /// a late or key-mismatched continuation is dropped by the
    /// pipeline and cannot consume a later slot (ADR-0005).
    #[callee(rdy = self.pending_paired_cont.len() < N_RD, vis = bypass)]
    pub fn lsq_dcache_paired_continuation(&mut self, mut msg: PairedLoadContinuation) {
        assert!(msg.space <= 1, "L1D: CHI space above NS width");
        msg.paddr = pure::key_addr(msg.space, msg.paddr);
        self.pending_paired_cont.push(msg);
    }

    #[callee(rdy = self.pending_pl2_load_resp.len() < self.held_pl2_load_free_slots() && self.state_fifo_count < RESP_DEPTH, vis = bypass)]
    pub fn l1d_pl2_load_resp(&mut self, mut msg: L1DPL2LoadResp) {
        assert!(msg.space <= 1, "L1D: CHI space above NS width");
        msg.phys_addr = pure::key_addr(msg.space, msg.phys_addr);
        self.pending_pl2_load_resp.push(msg);
    }

    #[callee(rdy = !self.pending_pl2_store_resp.valid() && self.state_held_pl2_store_resp.is_none() && self.state_store_fifo_count < L1D_STORE_RESP_DEPTH, vis = bypass)]
    pub fn l1d_pl2_store_resp(&mut self, msg: L1DPL2StoreResp) {
        self.pending_pl2_store_resp.set(msg);
    }

    #[callee(rdy = !self.pending_refill.valid() && self.evict_room(1), vis = bypass)]
    pub fn pl2_refill_push(&mut self, mut msg: PL2RefillPush) {
        assert!(msg.space <= 1, "L1D: CHI space above NS width");
        msg.line_addr = pure::key_addr(msg.space, msg.line_addr);
        self.pending_refill.set(msg);
    }

    #[callee(rdy = !self.pending_ctrl_cmd.valid() && self.state_held_ctrl_cmd.is_none() && self.evict_room(3) && self.state_ack_count < L1D_ACK_Q_DEPTH, vis = bypass)]
    pub fn cache_ctrl_cmd(&mut self, mut msg: CacheCtrlCmd) {
        assert!(msg.space <= 1, "L1D: CHI space above NS width");
        msg.line_addr = pure::key_addr(msg.space, msg.line_addr);
        self.pending_ctrl_cmd.set(msg);
    }

    /// Spec 1.18 PL2 snoop invalidation request. Acceptance
    /// reserves the snoop slot and acknowledgment capacity
    /// (spec 2.6); completion waits for a prerequisite drain
    /// (spec 3.10), so a stalled drain delays the acknowledgment
    /// and, through the one slot, further snoop acceptance.
    #[callee(rdy = !self.pending_snoop_req.valid() && !self.state_snoop.valid && self.state_snoop_ack_count < L1D_SNOOP_ACK_Q_DEPTH, vis = bypass)]
    pub fn snoop_inv_req(&mut self, mut msg: SnoopInvReq) {
        assert!(msg.space <= 1, "L1D: CHI space above NS width");
        msg.line_addr = pure::key_addr(msg.space, msg.line_addr);
        self.pending_snoop_req.set(msg);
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
            tid: 0,
            key: 0,
            is_frag1: false,
            data: 0,
            beat_data: DCACHE_BEAT_ZERO,
            exok: false,
            fault: 0,
            cflow_hint: 0,
            retry: false,
            age: 0,
        }; RESP_DEPTH];
        let mut fifo_push_count = 0usize;
        // Independent store-result pushes (spec 2.5): absorbed
        // store and PL2 store relay, at most two per cycle.
        let mut store_push = [RespEntry {
            chan: 0,
            tid: 0,
            key: 0,
            is_frag1: false,
            data: 0,
            beat_data: DCACHE_BEAT_ZERO,
            exok: false,
            fault: 0,
            cflow_hint: 0,
            retry: false,
            age: 0,
        }; 2];
        let mut store_push_count = 0usize;

        let mut evict_push = [0u64; L1D_EVICT_STAGE_CAP];
        let mut evict_push_id = [RELEASE_ID_NONE; L1D_EVICT_STAGE_CAP];
        let mut evict_push_count = 0usize;

        let mut ack_push = [0u16; L1D_ACK_Q_DEPTH];
        let mut ack_push_count = 0usize;

        let mut invals = [InvalOp { index: 0, way: 0 }; 4];
        let mut inval_count = 0usize;

        let mut touches = [TouchOp { index: 0, way: 0 }; L1D_TOUCH_CAP];
        let mut touch_count = 0usize;

        // RAM port claim ledger + activity counters for this
        // cycle (spec 2.1/2.7); folded into probe state at
        // commit through the step delta.
        let mut ram_ledger = RAM_LEDGER_EMPTY;
        let mut ram_perf = L1D_RAM_PERF_ZERO;
        let mut sbuf_absorb: Option<SbufAbsorb> = None;
        let mut sbuf_drop_idx: [Option<usize>; 2] = [None, None];
        let mut sbuf_prio_idx: Option<usize> = None;
        let mut store_beat_used = false;

        // Merge Layer-1 intake into working slots (held +
        // new); the held slot index is the lane (spec 1.4).
        let mut work_loads = self.state_held_load;
        let mut intake_lane = 0;
        while intake_lane < N_RD {
            for req in self.pending_load_req[intake_lane].drain() {
                assert!(
                    work_loads[intake_lane].is_none(),
                    "L1D: independent intake into occupied held lane slot"
                );
                work_loads[intake_lane] = Some(req);
            }
            intake_lane += 1;
        }
        let mut work_store = match self.state_held_store {
            Some(s) => Some(s),
            None => self.pending_store_req.try_consume(),
        };
        let mut work_pl2_loads = self.state_held_pl2_load_resp;
        for resp in self.pending_pl2_load_resp.drain() {
            let mut i = 0;
            while i < N_RD {
                if work_pl2_loads[i].is_none() {
                    work_pl2_loads[i] = Some(resp);
                    break;
                }
                i += 1;
            }
        }
        let mut work_pl2_store = match self.state_held_pl2_store_resp {
            Some(r) => Some(r),
            None => self.pending_pl2_store_resp.try_consume(),
        };
        let mut work_ctrl = match self.state_held_ctrl_cmd {
            Some(c) => Some(c),
            None => self.pending_ctrl_cmd.try_consume(),
        };
        // Snoop slot (spec 1.18/3.10): a request accepted this
        // cycle blocks its line from this cycle; the slot frees
        // in the cycle the invalidation applies and the ack
        // queues (Phase B.7).
        let mut work_snoop = self.state_snoop;
        if !work_snoop.valid {
            if let Some(sr) = self.pending_snoop_req.try_consume() {
                work_snoop = SnoopSlot {
                    valid: true,
                    line_addr: pure::line_addr_of(sr.line_addr),
                    snoop_id: sr.snoop_id,
                    event: sr.event,
                    departed_shared: false,
                };
            }
        }
        let snoop_line: Option<u64> = if work_snoop.valid {
            Some(work_snoop.line_addr)
        } else {
            None
        };
        // A live Sbuffer entry for the snoop line is the
        // prerequisite drain: it must reach PL2 before the
        // invalidation applies (3.10). It claims the PL2 store
        // port ahead of maintenance and ordered forms.
        let mut snoop_sbuf_idx: Option<usize> = None;
        if let Some(sla) = snoop_line {
            let mut si = 0;
            while si < NUM_SBUF {
                if self.state_sbuf[si].valid && self.state_sbuf[si].line_addr == sla {
                    snoop_sbuf_idx = Some(si);
                    break;
                }
                si += 1;
            }
        }
        let snoop_drain_pending = match snoop_sbuf_idx {
            Some(ei) => self.state_sbuf_attempted[ei],
            None => false,
        };
        let mut work_sbuf_attempted = self.state_sbuf_attempted;
        // §3.1/§3.5 bypass-key table: issue allocates in the work copy,
        // the relay matches the committed snapshot (a response cannot
        // return in its issue cycle, and keys are not reused before
        // their echo returns, §0.3).
        // Paired pipeline/pool work copies (I2); committed via the
        // step delta. Training ops stage here for commit.
        let mut work_paired_pipe = self.state_paired_pipe;
        let mut work_paired_pool = self.state_paired_pool;
        let mut work_paired_stamp = self.state_paired_stamp;
        let mut work_spec_gen = self.state_spec_gen;
        let mut trains = [TrainOp {
            index: 0,
            way: 0,
            tag: 0,
            fingerprint: 0,
        }; N_RD];
        let mut train_count = 0usize;

        let bypass_snapshot = self.state_bypass;
        let mut work_bypass = self.state_bypass;
        let mut work_relay_snap = self.state_relay_snap;

        // ---- Shared PL2 load-demand budget (spec 1.8: one R-wide
        // port across independent, paired C2 and pool forms) ----
        // Allocation order: promoted independent reads (3.8
        // MaxDeferrals) in Phase B.1, then pool/C2 demands in
        // Phase P (oldest first), then remaining independent reads
        // after Phase P. A demand that loses the budget stays
        // pending and retries next cycle; it never duplicates.
        let mut pl2_load_budget = N_RD;
        let mut work_held_load_defer = self.state_held_load_defer;
        let mut next_sbuf_defer = self.state_sbuf_defer;
        // Independent PL2 demands classified in B.1, issued after
        // Phase P with the remaining budget.
        let mut indep_issue: [Option<LoadToDCacheReq>; N_RD] = [None; N_RD];
        let mut indep_issue_refill = [false; N_RD];
        // Data RAM banks read by independent hits this cycle
        // (bank, line, sector); identical sectors share one read
        // (spec 2.7), any other same-bank read defers (0.2 1RW).
        let mut indep_claimed = [(0usize, 0u64, 0usize); 16];
        let mut indep_claimed_count = 0usize;
        // Banks of independent reads deferred this cycle; a new
        // fast grant must not take one for the next cycle (3.8
        // prior reservations / oldest demand first).
        let mut indep_deferred_banks = [0usize; 16];
        let mut indep_deferred_count = 0usize;

        // ---- Maintenance port arbitration (spec 3.8/4.3) ----
        // One serialized lookup per tag bank per cycle among
        // commands, snoops, drains, fills, independent reads
        // and non-fast pool lookups, in contender arrival
        // order. The queue work copies mutate through the
        // phases and commit through the step delta.
        let mut work_maint_q = self.state_maint_q;
        let mut work_maint_defer_store = self.state_maint_defer_store;
        let mut work_maint_defer_ctrl = self.state_maint_defer_ctrl;
        let mut work_maint_defer_snoop = self.state_maint_defer_snoop;
        // A completed or replaced single-slot contender never
        // inherits the previous occupant's aging.
        match work_store {
            Some(st)
                if st.memory_type == MEM_TYPE_CACHEABLE
                    && (st.cbo_type == CBO_INVAL
                        || st.cbo_type == CBO_CLEAN
                        || st.cbo_type == CBO_FLUSH) => {}
            _ => work_maint_defer_store = 0,
        }
        match work_ctrl {
            Some(cmd)
                if cmd.op == CBO_INVAL || cmd.op == CBO_CLEAN || cmd.op == CBO_FLUSH => {}
            _ => work_maint_defer_ctrl = 0,
        }
        if !work_snoop.valid {
            work_maint_defer_snoop = 0;
        }
        // Stale queue places retire before arbitration: the
        // contender completed, was dropped, or now waits on
        // the very operation behind it (a snoop-blocked or
        // INVAL-blocked read/command yields its place to the
        // snoop/INVAL, exactly as a command waiting for a
        // drain yields to the drain). It re-queues when it
        // next contends.
        {
            let mut bank = 0usize;
            while bank < 2 {
                let mut qi = 0usize;
                while qi < work_maint_q[bank].count {
                    let e = work_maint_q[bank].entries[qi];
                    let live = match e.class {
                        MAINT_FILL => match if self.pending_refill.valid() {
                            Some(self.pending_refill.peek())
                        } else {
                            None
                        } {
                            Some(rf) => {
                                pure::tag_bank(pure::extract_index(
                                    pure::line_addr_of(rf.line_addr),
                                    NUM_SETS,
                                )) == bank
                            }
                            None => false,
                        },
                        MAINT_INDEP => {
                            let lane = e.id as usize;
                            lane < N_RD
                                && match work_loads[lane] {
                                    Some(req) => {
                                        req.memory_type == MEM_TYPE_CACHEABLE
                                            && !req.excl
                                            && pure::tag_bank(pure::extract_index(
                                                req.paddr, NUM_SETS,
                                            )) == bank
                                            && snoop_line
                                                != Some(pure::line_addr_of(req.paddr))
                                            && match work_store {
                                                Some(st) => {
                                                    !(st.cbo_type == CBO_INVAL
                                                        && pure::line_addr_of(st.phys_addr)
                                                            == pure::line_addr_of(req.paddr))
                                                }
                                                None => true,
                                            }
                                            && match work_ctrl {
                                                Some(cmd) => {
                                                    !(cmd.op == CBO_INVAL
                                                        && pure::line_addr_of(cmd.line_addr)
                                                            == pure::line_addr_of(req.paddr))
                                                }
                                                None => true,
                                            }
                                    }
                                    None => false,
                                }
                        }
                        MAINT_STORE => match work_store {
                            Some(st) => {
                                st.memory_type == MEM_TYPE_CACHEABLE
                                    && (st.cbo_type == CBO_INVAL
                                        || st.cbo_type == CBO_CLEAN
                                        || st.cbo_type == CBO_FLUSH)
                                    && pure::tag_bank(pure::extract_index(
                                        pure::line_addr_of(st.phys_addr),
                                        NUM_SETS,
                                    )) == bank
                                    && snoop_line != Some(pure::line_addr_of(st.phys_addr))
                            }
                            None => false,
                        },
                        MAINT_CTRL => match work_ctrl {
                            Some(cmd) => {
                                (cmd.op == CBO_INVAL
                                    || cmd.op == CBO_CLEAN
                                    || cmd.op == CBO_FLUSH)
                                    && pure::tag_bank(pure::extract_index(
                                        pure::line_addr_of(cmd.line_addr),
                                        NUM_SETS,
                                    )) == bank
                                    && snoop_line != Some(pure::line_addr_of(cmd.line_addr))
                            }
                            None => false,
                        },
                        MAINT_DRAIN => {
                            let ei = e.id as usize;
                            ei < NUM_SBUF
                                && self.state_sbuf[ei].valid
                                && pure::tag_bank(pure::extract_index(
                                    self.state_sbuf[ei].line_addr,
                                    NUM_SETS,
                                )) == bank
                        }
                        MAINT_SNOOP => {
                            work_snoop.valid
                                && pure::tag_bank(pure::extract_index(
                                    work_snoop.line_addr,
                                    NUM_SETS,
                                )) == bank
                        }
                        MAINT_POOL => {
                            let pi = e.id as usize;
                            pi < RESP_DEPTH
                                && work_paired_pool[pi].valid
                                && work_paired_pool[pi].state == DEMAND_LOCAL
                                && pure::tag_bank(pure::extract_index(
                                    work_paired_pool[pi].paddr,
                                    NUM_SETS,
                                )) == bank
                                && snoop_line
                                    != Some(pure::line_addr_of(work_paired_pool[pi].paddr))
                                && match work_store {
                                    Some(st) => {
                                        !((st.cbo_type == CBO_INVAL
                                            || st.cbo_type == CBO_FLUSH)
                                            && pure::line_addr_of(st.phys_addr)
                                                == pure::line_addr_of(
                                                    work_paired_pool[pi].paddr,
                                                ))
                                    }
                                    None => true,
                                }
                                && match work_ctrl {
                                    Some(cmd) => {
                                        !((cmd.op == CBO_INVAL || cmd.op == CBO_FLUSH)
                                            && pure::line_addr_of(cmd.line_addr)
                                                == pure::line_addr_of(
                                                    work_paired_pool[pi].paddr,
                                                ))
                                    }
                                    None => true,
                                }
                        }
                        _ => false,
                    };
                    if live {
                        qi += 1;
                    } else {
                        pure::maint_q_remove(
                            &mut work_maint_q[bank],
                            e.class,
                            e.id,
                        );
                    }
                }
                bank += 1;
            }
        }
        // Due fast pool lookups reserve their maintenance
        // bank (spec 4.2 fixed return): every maintenance
        // user defers behind the reservation, so serialization
        // never moves a promised C4 presentation. A fast entry
        // with a registered payload reads no tag RAM and
        // reserves nothing.
        let mut fast_pool_maint_resv = [false; 2];
        {
            let mut pi = 0usize;
            while pi < RESP_DEPTH {
                let dem = work_paired_pool[pi];
                if dem.valid
                    && dem.state == DEMAND_LOCAL
                    && dem.fast
                    && dem.due_in <= 1
                    && !(dem.payload_valid
                        && dem.payload_patch_gen == self.state_patch_gen)
                {
                    fast_pool_maint_resv[pure::tag_bank(pure::extract_index(
                        dem.paddr, NUM_SETS,
                    ))] = true;
                }
                pi += 1;
            }
        }

        // ---- Maintenance publication arbitration (0.2/2.8) ----
        // A pending maintenance-replica write claims its tag
        // bank at cycle start: every maintenance lookup this
        // cycle defers behind it through its gate. The write
        // itself defers only behind a due fast pool lookup
        // with no registered payload (promised presentation);
        // the bank stays claimed while it waits, so no lookup
        // reads the stale replica row or acknowledges an
        // invalidation ahead of the publication.
        let mut maint_pub_write: Option<MaintPubSlot> = None;
        let mut next_maint_pub = MAINT_PUB_EMPTY;
        let mut maint_pub_resv = [false; 2];
        let mut refill_lane_defer = 0u8;
        if self.state_maint_pub.valid {
            let pub_bank = pure::tag_bank(pure::extract_index(
                self.state_maint_pub.line_addr,
                NUM_SETS,
            ));
            maint_pub_resv[pub_bank] = true;
            if fast_pool_maint_resv[pub_bank]
                && self.state_maint_pub.defer < L1D_MAX_DEFERRALS
            {
                next_maint_pub = self.state_maint_pub;
                next_maint_pub.defer += 1;
                ram_perf.maint_deferrals =
                    ram_perf.maint_deferrals.wrapping_add(1);
            } else {
                let _ = pure::claim_tag_maint(
                    &mut ram_ledger,
                    pure::extract_index(self.state_maint_pub.line_addr, NUM_SETS),
                );
                maint_pub_write = Some(self.state_maint_pub);
                ram_perf.tag_replica_writes = ram_perf
                    .tag_replica_writes
                    .wrapping_add(1 + self.state_maint_pub.lane_mask.count_ones() as u64);
                ram_perf.fill_publications =
                    ram_perf.fill_publications.wrapping_add(1);
            }
        }

        // ---- Phase A (§3.4): Refill staging ----
        // The push is peeked, not consumed, until the bank
        // arbitration after the reservation scan grants its
        // write banks. Victim selection and suppression
        // resolve here so the scan can allocate read grants
        // against the fill write banks: a promoted pool
        // entry wins and defers the fill whole, while a C3
        // fast slot (status not yet issued) and a due pool
        // entry without a registered payload (bank retry
        // form) yield their read grant to the fill write; a
        // registered payload presents beside it. A
        // suppressed fill always consumes: it writes no bank.
        let refill_peek = if self.pending_refill.valid() {
            Some(self.pending_refill.peek())
        } else {
            None
        };
        let mut refill_opt: Option<PL2RefillPush> = None;
        let mut refill_victim_way = 0usize;
        let mut refill_evict_line: Option<u64> = None;
        let mut refill_suppress = false;
        let refill_saved_evict_count = evict_push_count;
        let refill_saved_inval_count = inval_count;
        let mut refill_bank_mask = [false; 128];

        // Maintenance-port deferral of the fill whole: the
        // push stays pending exactly once, no victim scan or
        // departure staging happens, and the staged line is
        // not visible this cycle (a demand for it misses or
        // repeats its lookup, exactly as under the existing
        // fill bank deferral). Suppression by a same-line
        // INVAL/FLUSH or snoop is decided before the gate and
        // consumes without a lookup, so a deferred suppressor
        // can never let the fill install behind it (6.2).
        let mut fill_maint_deferred = false;
        if let Some(rf) = refill_peek {
            // §1.12: the push names one aligned line; mask defensively so a
            // stray offset cannot alias tag/index extraction downstream.
            let rf_la = pure::line_addr_of(rf.line_addr);
            let index = pure::extract_index(rf_la, NUM_SETS);
            let tg = pure::extract_tag(rf_la, idx_bits);
            let maint_bank = pure::tag_bank(index);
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
            // Spec 3.10: the snoop suppresses every older fill
            // that could restore its line.
            let snoop_suppress = snoop_line == Some(rf_la);
            if st_suppress || cmd_suppress || snoop_suppress {
                refill_suppress = true;
                pure::maint_q_remove(
                    &mut work_maint_q[maint_bank],
                    MAINT_FILL,
                    0,
                );
            } else if self.state_maint_pub.valid
                || fast_pool_maint_resv[maint_bank]
                || !pure::maint_gate(
                    &work_maint_q[maint_bank],
                    MAINT_FILL,
                    0,
                    self.state_fill_defer >= L1D_MAX_DEFERRALS,
                    false,
                    false,
                    ram_ledger.tag_maint[maint_bank],
                )
            {
                fill_maint_deferred = true;
                ram_perf.maint_deferrals = ram_perf.maint_deferrals.wrapping_add(1);
                pure::maint_q_push(
                    &mut work_maint_q[maint_bank],
                    MAINT_FILL,
                    0,
                );
            } else {
                // Victim/refresh scan reads the maintenance
                // replica, claiming its bank for the cycle.
                pure::maint_q_remove(
                    &mut work_maint_q[maint_bank],
                    MAINT_FILL,
                    0,
                );
                ram_perf.tag_maint_reads = ram_perf.tag_maint_reads.wrapping_add(1);
                if !pure::claim_tag_maint(&mut ram_ledger, index) {
                    ram_perf.ram_port_conflicts =
                        ram_perf.ram_port_conflicts.wrapping_add(1);
                }
                let mut hit_way: Option<usize> = None;
                let mut w = 0;
                while w < ASSOC {
                    if self.state_tag_valid[index][w] && self.maint_tag(index, w) == tg {
                        if hit_way.is_none() {
                            hit_way = Some(w);
                        } else if inval_count < 4 {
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
                        let ev_la =
                            pure::line_addr_from(self.maint_tag(index, vw), index, idx_bits);
                        refill_evict_line = Some(ev_la);
                        evict_push[evict_push_count] = ev_la;
                        evict_push_count = evict_push_count.wrapping_add(1);
                    }
                }
                // §3.4: accept only with capacity for a possible departure.
                // Reserve room for same-cycle held maintenance departures too;
                // a suppressed push installs nothing and evicts nothing rather
                // than wrap the departure queue and lose a notice.
                let maint_reserve = (if work_store.is_some() { 1 } else { 0 })
                    + (if work_ctrl.is_some() { 1 } else { 0 });
                let room_suppress = refill_evict_line.is_some()
                    && self
                        .state_evict_count
                        .wrapping_add(1)
                        .wrapping_add(maint_reserve)
                        > L1D_EVICT_Q_DEPTH;
                if room_suppress {
                    refill_suppress = true;
                    if refill_evict_line.is_some() {
                        evict_push_count = refill_saved_evict_count;
                    }
                }
                // Fill write banks under one grant (spec 2.1):
                // every sector bank of the victim way. Empty
                // for a suppressed fill.
                if !refill_suppress {
                    let mut sec = 0usize;
                    while sec < 4 {
                        let bank = pure::bank_id(index, refill_victim_way, sec, NUM_SETS, ASSOC);
                        if bank < 128 {
                            refill_bank_mask[bank] = true;
                        }
                        sec += 1;
                    }
                }
            }
        }

        // ---- Drain promotion (spec 3.8 MaxDeferrals) ----
        // A drainable Sbuffer entry that has lost the PL2 store
        // port MaxDeferrals times wins it this cycle; maintenance
        // and ordered forms hold. A same-line INVAL still drops
        // the entry first (3.6 discard), so it does not promote
        // against that operation.
        let mut drain_promoted = false;
        {
            let mut oldest_idx: Option<usize> = None;
            let mut oldest_stamp = 0u64;
            let mut si = 0usize;
            while si < NUM_SBUF {
                let e = self.state_sbuf[si];
                if e.valid && (oldest_idx.is_none() || e.stamp < oldest_stamp) {
                    oldest_idx = Some(si);
                    oldest_stamp = e.stamp;
                }
                si += 1;
            }
            let mut si = 0usize;
            while si < NUM_SBUF {
                let e = self.state_sbuf[si];
                let drainable = e.valid && (!e.ordered || oldest_idx == Some(si));
                if drainable && self.state_sbuf_defer[si] >= L1D_MAX_DEFERRALS {
                    let inval_same = match work_store {
                        Some(st) => {
                            st.cbo_type == CBO_INVAL
                                && pure::line_addr_of(st.phys_addr) == e.line_addr
                        }
                        None => false,
                    } || match work_ctrl {
                        Some(cmd) => {
                            cmd.op == CBO_INVAL && pure::line_addr_of(cmd.line_addr) == e.line_addr
                        }
                        None => false,
                    };
                    if !inval_same {
                        drain_promoted = true;
                    }
                }
                si += 1;
            }
        }

        // Promoted-drain merge banks (spec 3.8): the oldest
        // promoted drainable entry reserves its masked sector
        // banks against younger grants (independent reads, new
        // fast grants, a due-count pool entry becoming due and
        // a refill write), so bank deferral of the drain is
        // bounded by the reservations already granted. The
        // mask is recomputed from the entry and the resident
        // way each cycle; an absorb that adds a sector this
        // cycle is covered from the next cycle, when the entry
        // mask carries it.
        let mut promoted_drain_mask = [false; 128];
        if drain_promoted {
            let mut oldest_idx: Option<usize> = None;
            let mut oldest_stamp = 0u64;
            let mut si = 0usize;
            while si < NUM_SBUF {
                let e = self.state_sbuf[si];
                if e.valid && (oldest_idx.is_none() || e.stamp < oldest_stamp) {
                    oldest_idx = Some(si);
                    oldest_stamp = e.stamp;
                }
                si += 1;
            }
            let mut victim: Option<usize> = None;
            let mut victim_stamp = u64::MAX;
            let mut si = 0usize;
            while si < NUM_SBUF {
                let e = self.state_sbuf[si];
                let drainable = e.valid && (!e.ordered || oldest_idx == Some(si));
                if drainable
                    && self.state_sbuf_defer[si] >= L1D_MAX_DEFERRALS
                    && e.stamp < victim_stamp
                {
                    let inval_same = match work_store {
                        Some(st) => {
                            st.cbo_type == CBO_INVAL
                                && pure::line_addr_of(st.phys_addr) == e.line_addr
                        }
                        None => false,
                    } || match work_ctrl {
                        Some(cmd) => {
                            cmd.op == CBO_INVAL && pure::line_addr_of(cmd.line_addr) == e.line_addr
                        }
                        None => false,
                    };
                    if !inval_same {
                        victim = Some(si);
                        victim_stamp = e.stamp;
                    }
                }
                si += 1;
            }
            if let Some(vi) = victim {
                let e = self.state_sbuf[vi];
                let index = pure::extract_index(e.line_addr, NUM_SETS);
                let tg = pure::extract_tag(e.line_addr, idx_bits);
                let mut w = 0usize;
                while w < ASSOC {
                    if self.state_tag_valid[index][w] && self.maint_tag(index, w) == tg {
                        let mut sec = 0usize;
                        while sec < 4 {
                            if (e.line_mask >> (sec * L1D_SECTOR_BYTES)) & 0xFFFF != 0 {
                                let bank = pure::bank_id(index, w, sec, NUM_SETS, ASSOC);
                                if bank < 128 {
                                    promoted_drain_mask[bank] = true;
                                }
                            }
                            sec += 1;
                        }
                        break;
                    }
                    w += 1;
                }
            }
        }
        // Pending-fill bank deferral (spec 0.2/3.8): a fill
        // whose write banks name a promoted pool entry
        // (or a promoted drain merge bank) stays pending and
        // retries next cycle; the push is retained exactly
        // once in the intake slot, which also keeps prologue
        // acceptance blocked while the tag update is pending.
        let mut next_fill_defer = self.state_fill_defer;
        let fill_promoted = self.state_fill_defer >= L1D_MAX_DEFERRALS;
        let mut fill_deferred_mask = [false; 128];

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
                    Some(cmd) => cmd.op == CBO_INVAL && pure::line_addr_of(cmd.line_addr) == la,
                    None => false,
                };
                if snoop_line == Some(la) {
                    // Spec 3.10: new accesses to the snoop line
                    // block during the invalidation. The store
                    // holds and absorbs after the ack, so its
                    // bytes follow the snoop and are never
                    // discarded by it.
                    blocked_absorb_line = Some(la);
                } else if ctrl_inval_same {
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

        // Predicted drain merge banks (spec 0.2/3.8): the
        // drain candidate Phase B2 will select, resolved
        // here so the reservation scan can allocate read
        // grants against its masked merge banks, exactly as
        // for the fill write. A promoted pool entry wins
        // and defers the drain whole in Phase B2; a C3 fast
        // slot yields only its payload registration (the
        // presentation lookup keeps the fast slot), a due
        // pool entry without a registered payload takes its
        // bank retry, and a registered payload presents
        // beside the merge. If Phase B2 selects a
        // different entry (a maintenance beat or a stalled
        // store sink intervenes), its actual merge banks
        // are rechecked there against every grant.
        let mut drain_bank_mask = [false; 128];
        {
            let mut oldest_idx: Option<usize> = None;
            let mut oldest_stamp = 0u64;
            let mut si = 0usize;
            while si < NUM_SBUF {
                let e = self.state_sbuf[si];
                if e.valid && (oldest_idx.is_none() || e.stamp < oldest_stamp) {
                    oldest_idx = Some(si);
                    oldest_stamp = e.stamp;
                }
                si += 1;
            }
            let mut drainable = [false; NUM_SBUF];
            let mut si = 0usize;
            while si < NUM_SBUF {
                let e = self.state_sbuf[si];
                let dropped = match work_store {
                    Some(st) => {
                        st.cbo_type == CBO_INVAL
                            && pure::line_addr_of(st.phys_addr) == e.line_addr
                    }
                    None => false,
                } || match work_ctrl {
                    Some(cmd) => {
                        cmd.op == CBO_INVAL
                            && pure::line_addr_of(cmd.line_addr) == e.line_addr
                    }
                    None => false,
                };
                if e.valid && !dropped && (!e.ordered || oldest_idx == Some(si)) {
                    drainable[si] = true;
                }
                si += 1;
            }
            let snoop_victim = match snoop_sbuf_idx {
                Some(v) if drainable[v] && self.state_sbuf_attempted[v] => Some(v),
                _ => None,
            };
            let mut promoted_victim: Option<usize> = None;
            let mut promoted_stamp = u64::MAX;
            let mut prio_victim: Option<usize> = None;
            let mut oldest_eligible: Option<usize> = None;
            let mut oldest_eligible_stamp = u64::MAX;
            let mut si = 0usize;
            while si < NUM_SBUF {
                if drainable[si] {
                    let e = self.state_sbuf[si];
                    if self.state_sbuf_defer[si] >= L1D_MAX_DEFERRALS
                        && e.stamp < promoted_stamp
                    {
                        promoted_victim = Some(si);
                        promoted_stamp = e.stamp;
                    }
                    let prio = match work_store {
                        Some(st) => {
                            (st.cbo_type == CBO_CLEAN || st.cbo_type == CBO_FLUSH)
                                && pure::line_addr_of(st.phys_addr) == e.line_addr
                        }
                        None => false,
                    } || match work_ctrl {
                        Some(cmd) => {
                            (cmd.op == CBO_CLEAN || cmd.op == CBO_FLUSH)
                                && pure::line_addr_of(cmd.line_addr) == e.line_addr
                        }
                        None => false,
                    };
                    if prio && prio_victim.is_none() {
                        prio_victim = Some(si);
                    }
                    if e.stamp < oldest_eligible_stamp {
                        oldest_eligible = Some(si);
                        oldest_eligible_stamp = e.stamp;
                    }
                }
                si += 1;
            }
            let victim = match snoop_victim {
                Some(v) => Some(v),
                None => match promoted_victim {
                    Some(v) => Some(v),
                    None => match prio_victim {
                        Some(v) => Some(v),
                        None => oldest_eligible,
                    },
                },
            };
            if let Some(vi) = victim {
                let e = self.state_sbuf[vi];
                let mut eff_mask = e.line_mask;
                if let Some(st) = intake_store_snap {
                    if pure::is_absorbable(&st)
                        && pure::line_addr_of(st.phys_addr) == e.line_addr
                    {
                        eff_mask |= if st.use_bank_map && !pure::is_zero_block(&st) {
                            pure::bank_map_mask(&st.bank_map)
                        } else {
                            let (off, sz, _sd) = pure::store_effect(&st);
                            pure::span_mask(off, sz)
                        };
                    }
                }
                let index = pure::extract_index(e.line_addr, NUM_SETS);
                let tg = pure::extract_tag(e.line_addr, idx_bits);
                let mut w = 0usize;
                while w < ASSOC {
                    if self.state_tag_valid[index][w] && self.maint_tag(index, w) == tg {
                        let mut sec = 0usize;
                        while sec < 4 {
                            if (eff_mask >> (sec * L1D_SECTOR_BYTES)) & 0xFFFF != 0 {
                                let bank = pure::bank_id(index, w, sec, NUM_SETS, ASSOC);
                                if bank < 128 {
                                    drain_bank_mask[bank] = true;
                                }
                            }
                            sec += 1;
                        }
                        break;
                    }
                    w += 1;
                }
            }
        }

        // ---- Bank reservations for reads due this cycle ----
        // Fast returns hold their grant from C2 arbitration (3.8):
        // the C3 status slot reads this cycle, and a due pool
        // entry presents this cycle. Pool winners are selected in
        // Phase P.1 order (fast first, then age, one per lane) so
        // only entries that will actually read reserve a bank.
        let mut reserved_fast_banks = [0usize; 16];
        let mut reserved_fast_count = 0usize;
        let mut pipe_fast_banks = [0usize; 16];
        let mut pipe_fast_count = 0usize;
        let mut reserved_pool_banks = [0usize; 16];
        let mut reserved_pool_count = 0usize;
        // Registered pool service order, shared by the bank
        // reservation scan below and Phase P.1: scatter the
        // live entries by the rank registered at the last
        // commit edge. The rank order is exactly the former
        // serial scan order (fast first, then age, then slot
        // index); a rank set that does not scatter cleanly
        // (only reachable through host state manipulation)
        // falls back to recomputing that order directly.
        let mut pool_order = [usize::MAX; RESP_DEPTH];
        let mut pool_order_count = 0usize;
        {
            let mut scatter_ok = true;
            let mut i = 0usize;
            while i < RESP_DEPTH {
                let e = self.state_paired_pool[i];
                if e.valid {
                    let r = e.rank as usize;
                    if r >= RESP_DEPTH || pool_order[r] != usize::MAX {
                        scatter_ok = false;
                        break;
                    }
                    pool_order[r] = i;
                    pool_order_count += 1;
                }
                i += 1;
            }
            if scatter_ok {
                let mut r = 0usize;
                while r < pool_order_count {
                    if pool_order[r] == usize::MAX {
                        scatter_ok = false;
                        break;
                    }
                    r += 1;
                }
            }
            if !scatter_ok {
                pool_order = [usize::MAX; RESP_DEPTH];
                pool_order_count = 0;
                let mut i = 0usize;
                while i < RESP_DEPTH {
                    if self.state_paired_pool[i].valid {
                        let e = self.state_paired_pool[i];
                        let mut at = pool_order_count;
                        while at > 0 {
                            let b = self.state_paired_pool[pool_order[at - 1]];
                            let e_first = (e.fast && !b.fast)
                                || (e.fast == b.fast && e.age < b.age);
                            if !e_first {
                                break;
                            }
                            pool_order[at] = pool_order[at - 1];
                            at -= 1;
                        }
                        pool_order[at] = i;
                        pool_order_count += 1;
                    }
                    i += 1;
                }
            }
        }
        // Bank claim masks mirroring the reservation lists
        // below: a claim check is one mask bit, not a list scan.
        let mut reserved_fast_mask = [false; 128];
        let mut reserved_pool_mask = [false; 128];
        // Promised pool fast returns and promoted pool
        // recovery entries: the read grants a fill write
        // defers against (see Phase A).
        let mut pool_fast_mask = [false; 128];
        {
            let mut lane = 0usize;
            while lane < N_RD {
                let slot = self.state_paired_pipe[lane][2];
                if slot.valid && slot.data_on_time && slot.hit_way_valid {
                    let set = pure::extract_index(slot.paddr, NUM_SETS);
                    let smask = pure::sector_mask(
                        pure::byte_offset(slot.paddr),
                        slot.size as usize,
                        slot.use_bank_map,
                        &slot.bank_map,
                    );
                    let mut sec = 0usize;
                    while sec < 4 {
                        if smask.wrapping_shr(sec as u32) & 1 != 0 {
                            let bank = pure::bank_id(set, slot.hit_way, sec, NUM_SETS, ASSOC);
                            // A C3 fast slot whose bank a
                            // fill or drain-merge write names
                            // yields its read grant: a fill
                            // revokes data_on_time before the
                            // status slot issues (recovery
                            // return), a drain merge only skips
                            // payload registration and the
                            // presentation lookup keeps the
                            // fast slot. No read names the bank
                            // this cycle.
                            let grant = !(bank < 128
                                && (refill_bank_mask[bank] || drain_bank_mask[bank]));
                            if grant && bank < 128 {
                                reserved_fast_mask[bank] = true;
                            }
                            if grant && reserved_fast_count < 16 {
                                reserved_fast_banks[reserved_fast_count] = bank;
                                reserved_fast_count += 1;
                            }
                            if grant && pipe_fast_count < 16 {
                                pipe_fast_banks[pipe_fast_count] = bank;
                                pipe_fast_count += 1;
                            }
                        }
                        sec += 1;
                    }
                }
                lane += 1;
            }
            let mut lane_presented = [false; N_RD];
            let mut iter = 0usize;
            while iter < pool_order_count {
                let pi = pool_order[iter];
                iter += 1;
                let dem = self.state_paired_pool[pi];
                if dem.state == DEMAND_WAIT_PL2 || dem.state == DEMAND_NEED_PL2 || dem.due_in > 1 {
                    continue;
                }
                if lane_presented[dem.lane] {
                    continue;
                }
                if dem.state == DEMAND_RESULT {
                    if self.lsq_dcache_paired_load_resp.rdy() {
                        lane_presented[dem.lane] = true;
                    }
                    continue;
                }
                // DEMAND_LOCAL due: reserve its banks if free.
                // A registered payload presents from its
                // register, not the data RAM (spec 4.2), so a
                // write bank needs no read grant against it:
                // the entry presents on schedule and the
                // write proceeds. An entry without a valid
                // payload repeats the lookup in its
                // presentation cycle and takes a bank retry
                // against a fill or drain-merge write, until
                // MaxDeferrals losses promote it ahead of
                // the write.
                let payload_registered = dem.payload_valid
                    && dem.payload_patch_gen == self.state_patch_gen;
                if dem.hit_way_valid {
                    let set = pure::extract_index(dem.paddr, NUM_SETS);
                    let smask = pure::sector_mask(
                        pure::byte_offset(dem.paddr),
                        dem.size as usize,
                        dem.use_bank_map,
                        &dem.bank_map,
                    );
                    let mut conflict = false;
                    let mut sec = 0usize;
                    while sec < 4 {
                        if smask.wrapping_shr(sec as u32) & 1 != 0 {
                            let bank = pure::bank_id(set, dem.hit_way, sec, NUM_SETS, ASSOC);
                            if bank < 128
                                && (reserved_fast_mask[bank]
                                    || reserved_pool_mask[bank]
                                    || (!payload_registered
                                        && (dem.bank_defer < L1D_MAX_DEFERRALS
                                            || fill_promoted)
                                        && (refill_bank_mask[bank]
                                            || drain_bank_mask[bank])))
                            {
                                conflict = true;
                            }
                        }
                        sec += 1;
                    }
                    if conflict {
                        continue;
                    }
                    let mut sec = 0usize;
                    while sec < 4 {
                        if smask.wrapping_shr(sec as u32) & 1 != 0 {
                            let bank = pure::bank_id(set, dem.hit_way, sec, NUM_SETS, ASSOC);
                            // No read grant on a write bank
                            // for a registered payload (see
                            // above); other sectors reserve
                            // normally for independent-read
                            // arbitration.
                            let grant = !(payload_registered
                                && bank < 128
                                && (refill_bank_mask[bank] || drain_bank_mask[bank]));
                            if grant && dem.fast {
                                if bank < 128 {
                                    reserved_fast_mask[bank] = true;
                                    pool_fast_mask[bank] = true;
                                }
                                if reserved_fast_count < 16 {
                                    reserved_fast_banks[reserved_fast_count] = bank;
                                    reserved_fast_count += 1;
                                }
                            } else if grant {
                                if bank < 128 {
                                    reserved_pool_mask[bank] = true;
                                    if dem.bank_defer >= L1D_MAX_DEFERRALS {
                                        pool_fast_mask[bank] = true;
                                    }
                                }
                                if reserved_pool_count < 16 {
                                    reserved_pool_banks[reserved_pool_count] = bank;
                                    reserved_pool_count += 1;
                                }
                            }
                        }
                        sec += 1;
                    }
                }
                lane_presented[dem.lane] = true;
            }
        }

        // Fill bank grant (spec 0.2 1RW, 3.8): a promoted
        // pool entry naming a fill write bank, or a
        // promoted drain merge naming one, defers the fill
        // whole: the departure staging rolls back, the push
        // stays pending exactly once, and victim selection
        // repeats against the then-current arrays. The loss
        // counts toward promotion, which bars younger fast
        // grants from these banks; prologue acceptance is
        // already blocked while the push is pending, so the
        // entries ahead of the fill are finite. A promoted
        // fill wins its write banks outright: the scan
        // withholds pool grants from them, and the drain
        // merge defers whole in Phase B2. Without this, a
        // promoted drain and the fill each claim the
        // maintenance bank against the other's progress.
        // Every other read grant was allocated against the
        // fill banks in the reservation scan above.
        if refill_peek.is_none() {
            next_fill_defer = 0;
        } else if fill_maint_deferred {
            // The maintenance-port loss counts toward fill
            // promotion exactly as a bank loss; the queue
            // place was taken in Phase A.
            if next_fill_defer < L1D_MAX_DEFERRALS {
                next_fill_defer += 1;
            }
        } else {
            let mut refill_bank_conflict = false;
            if !fill_promoted {
                let mut bank = 0usize;
                while bank < 128 {
                    if refill_bank_mask[bank]
                        && (pool_fast_mask[bank] || promoted_drain_mask[bank])
                    {
                        refill_bank_conflict = true;
                    }
                    bank += 1;
                }
            }
            if refill_bank_conflict {
                evict_push_count = refill_saved_evict_count;
                inval_count = refill_saved_inval_count;
                fill_deferred_mask = refill_bank_mask;
                // Claimed the maintenance bank but lost the
                // write banks to a promoted pool/drain that
                // progresses this cycle: keep the head place
                // so the fill retries first next cycle (its
                // arrival is the oldest; rotating to the tail
                // would compound one bank loss into a full
                // queue wait per retry).
                if let Some(rf) = refill_peek {
                    let mb = pure::tag_bank(pure::extract_index(
                        pure::line_addr_of(rf.line_addr),
                        NUM_SETS,
                    ));
                    pure::maint_q_push_front(
                        &mut work_maint_q[mb],
                        MAINT_FILL,
                        0,
                    );
                }
                ram_perf.data_bank_deferrals =
                    ram_perf.data_bank_deferrals.wrapping_add(1);
                if next_fill_defer < L1D_MAX_DEFERRALS {
                    next_fill_defer += 1;
                }
            } else {
                refill_opt = self.pending_refill.try_consume();
                // The fill claimed the maintenance port ahead
                // of a pending snoop and replaces its line:
                // the staged notice is the snoop's shared
                // departure (3.7), upgraded to its identity.
                if work_snoop.valid && refill_evict_line == snoop_line {
                    work_snoop.departed_shared = true;
                    let mut ei = 0usize;
                    while ei < evict_push_count {
                        if evict_push[ei] == work_snoop.line_addr {
                            evict_push_id[ei] = if work_snoop.event {
                                work_snoop.snoop_id
                            } else {
                                RELEASE_ID_NONE
                            };
                        }
                        ei += 1;
                    }
                }
                next_fill_defer = 0;
            }
        }

        // Staged fill slot (spec 2.3): owns the destination way
        // from victim selection through publication/suppression.
        // Sector preparation completes in Phase B2, which sets
        // `written_sectors`; until then no sector is written and
        // the shared valid bit cannot publish the line (2.8).
        let staged_fill = match refill_opt {
            Some(rf) => StagedFillSlot {
                valid: true,
                line_addr: pure::line_addr_of(rf.line_addr),
                line_data: rf.line_data,
                way: refill_victim_way,
                written_sectors: 0,
                suppressed: refill_suppress,
            },
            None => STAGED_FILL_EMPTY,
        };

        // ---- Phase B.1: Load classification (§3.1) ----
        // Promoted reads (MaxDeferrals losses) classify first so
        // they claim bank/budget ahead of younger independent
        // reads. Among ordinary reads the oldest demand wins
        // (3.8): classification order is deferral age
        // descending, equal ages ascending lane. Fixed lane
        // order would let the low lanes alternate data-bank
        // wins while the high lane ages a full MaxDeferrals
        // on every load once maintenance lookups serialize.
        let mut indep_order = [0usize; N_RD];
        {
            let mut oi = 0usize;
            while oi < N_RD {
                indep_order[oi] = oi;
                oi += 1;
            }
            let mut a = 1usize;
            while a < N_RD {
                let key = indep_order[a];
                let mut b = a;
                while b > 0
                    && (work_held_load_defer[indep_order[b - 1]]
                        < work_held_load_defer[key]
                        || (work_held_load_defer[indep_order[b - 1]]
                            == work_held_load_defer[key]
                            && indep_order[b - 1] > key))
                {
                    indep_order[b] = indep_order[b - 1];
                    b -= 1;
                }
                indep_order[b] = key;
                a += 1;
            }
        }
        let mut pass = 0usize;
        while pass < 2 {
            let mut oi = 0usize;
            while oi < N_RD {
                let li = indep_order[oi];
                oi += 1;
                let promoted_load = work_held_load_defer[li] >= L1D_MAX_DEFERRALS;
                if (pass == 0) == promoted_load {
                    if let Some(req) = work_loads[li] {
                        if snoop_line == Some(pure::line_addr_of(req.paddr)) {
                            // Spec 3.10: blocked line; the demand
                            // waits for release and repeats the
                            // physical lookup.
                        } else if req.memory_type == MEM_TYPE_CACHEABLE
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
                                if promoted_load && pl2_load_budget > 0 {
                                    self.l1d_pl2_load_req.call(L1DPL2LoadReq { space: pure::key_space(req.paddr), tid: req.tid, order: req.order,
                                        phys_addr: pure::key_pa(req.paddr),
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
                                    pl2_load_budget -= 1;
                                    if let Some(bs) = bypass_slot {
                                        work_bypass[bs] = BypassEntry {
                                            valid: true,
                                            tid: req.tid,
                                            idx: req.idx,
                                            is_frag1: req.is_frag1,
                                        };
                                    }
                                    work_loads[li] = None;
                                    work_held_load_defer[li] = 0;
                                } else {
                                    // Ordinary independent demand: issue
                                    // after Phase P with the budget the
                                    // older paired demands leave (1.8).
                                    indep_issue[li] = Some(req);
                                    indep_issue_refill[li] = false;
                                }
                            }
                        } else if {
                            // Maintenance port (3.8/4.3): a
                            // staged hit reads no tag RAM and
                            // never queues; every other
                            // cacheable classification claims
                            // its bank or defers whole in the
                            // held lane slot.
                            let staged = match refill_opt {
                                Some(rf) => {
                                    !refill_suppress
                                        && pure::line_addr_of(rf.line_addr)
                                            == pure::line_addr_of(req.paddr)
                                }
                                None => false,
                            };
                            let mb = pure::tag_bank(pure::extract_index(req.paddr, NUM_SETS));
                            // A promoted read bypasses its queue
                            // place only past an ineligible head
                            // (waiting drain, stalled PL2 port,
                            // prerequisite snoop drain) or a
                            // same-class head whose own aging
                            // has not promoted it yet (the head
                            // ages on each bypass loss, then
                            // claims first); an eligible
                            // command/snoop/drain head claims
                            // first, so the read cannot starve it
                            // by repeatedly claiming and losing
                            // the data bank. A promoted
                            // same-class head must claim before
                            // a younger promoted read: otherwise
                            // the younger read, classified
                            // first by lane order, claims the
                            // bank every cycle, loses the data
                            // bank to a promoted drain, and its
                            // queue place never moves, starving
                            // the head, the drain and a queued
                            // fill behind it.
                            let head_class = if work_maint_q[mb].count > 0 {
                                work_maint_q[mb].entries[0].class
                            } else {
                                MAINT_FILL
                            };
                            let head_id = if work_maint_q[mb].count > 0 {
                                work_maint_q[mb].entries[0].id as usize
                            } else {
                                0
                            };
                            let mut head_cam_wait = false;
                            {
                                let wait_line = match head_class {
                                    MAINT_STORE => match work_store {
                                        Some(st)
                                            if st.cbo_type == CBO_CLEAN
                                                || st.cbo_type == CBO_FLUSH =>
                                        {
                                            Some(pure::line_addr_of(st.phys_addr))
                                        }
                                        _ => None,
                                    },
                                    MAINT_CTRL => match work_ctrl {
                                        Some(cmd)
                                            if cmd.op == CBO_CLEAN
                                                || cmd.op == CBO_FLUSH =>
                                        {
                                            Some(pure::line_addr_of(cmd.line_addr))
                                        }
                                        _ => None,
                                    },
                                    _ => None,
                                };
                                if let Some(wl) = wait_line {
                                    let mut si = 0usize;
                                    while si < NUM_SBUF {
                                        if self.state_sbuf[si].valid
                                            && self.state_sbuf[si].line_addr == wl
                                        {
                                            head_cam_wait = true;
                                        }
                                        si += 1;
                                    }
                                }
                            }
                            let promoted_bypass_queue = match head_class {
                                MAINT_STORE => {
                                    head_cam_wait
                                        || drain_promoted
                                        || snoop_drain_pending
                                        || !self.l1d_pl2_store_req.rdy()
                                }
                                MAINT_CTRL => head_cam_wait,
                                MAINT_SNOOP => snoop_drain_pending,
                                MAINT_DRAIN => !self.l1d_pl2_store_req.rdy(),
                                MAINT_INDEP => {
                                    head_id >= N_RD
                                        || work_held_load_defer[head_id]
                                            < L1D_MAX_DEFERRALS
                                }
                                _ => true,
                            };
                            !staged
                                && (fast_pool_maint_resv[mb]
                                    || !pure::maint_gate(
                                        &work_maint_q[mb],
                                        MAINT_INDEP,
                                        li as u8,
                                        promoted_load,
                                        false,
                                        promoted_bypass_queue,
                                        ram_ledger.tag_maint[mb] || maint_pub_resv[mb],
                                    ))
                        } {
                            let mb = pure::tag_bank(pure::extract_index(req.paddr, NUM_SETS));
                            ram_perf.maint_deferrals =
                                ram_perf.maint_deferrals.wrapping_add(1);
                            if work_held_load_defer[li] < L1D_MAX_DEFERRALS {
                                work_held_load_defer[li] += 1;
                            }
                            pure::maint_q_push(
                                &mut work_maint_q[mb],
                                MAINT_INDEP,
                                li as u8,
                            );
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
                            // Claiming the port (or a staged hit
                            // that needs no claim) leaves the
                            // queue; an outcome that cannot
                            // complete re-queues at the tail.
                            pure::maint_q_remove(
                                &mut work_maint_q[pure::tag_bank(index)],
                                MAINT_INDEP,
                                li as u8,
                            );
                            if !hit {
                                // Physical lookup: maintenance replica.
                                ram_perf.tag_maint_reads =
                                    ram_perf.tag_maint_reads.wrapping_add(1);
                                if !pure::claim_tag_maint(&mut ram_ledger, index) {
                                    ram_perf.ram_port_conflicts =
                                        ram_perf.ram_port_conflicts.wrapping_add(1);
                                }
                                let tg = pure::extract_tag(req.paddr, idx_bits);
                                let mut w = 0;
                                while w < ASSOC {
                                    if self.state_tag_valid[index][w]
                                        && self.maint_tag(index, w) == tg
                                    {
                                        hit = true;
                                        hit_array_way = Some(w);
                                        base_line = self.data_line(index, w);
                                        break;
                                    }
                                    w += 1;
                                }
                            }
                            let (fd, fm) =
                                pure::sbuf_fresh(la, &self.state_recent_drain, &self.state_sbuf, intake_store_snap);
                            let off = pure::byte_offset(req.paddr);
                            let span = if req.use_bank_map {
                                pure::bank_map_mask(&req.bank_map)
                            } else {
                                pure::span_mask(off, req.size as usize)
                            };
                            // Bank arbitration (0.2 1RW, 3.8 prior
                            // reservations): a resident read defers if a
                            // granted fast read, a due pool read, an
                            // earlier independent read, this cycle's
                            // fill write or a promoted drain merge
                            // takes any of its banks this cycle.
                            // Identical sectors share one independent
                            // read (2.7). A promoted read may pass a
                            // pool recovery reservation (the pool
                            // entry then defers in P.1), never a
                            // promised fast return or a write grant.
                            let mut fast_conflict = false;
                            let mut pool_conflict = false;
                            let mut indep_conflict = false;
                            let mut fill_write_conflict = false;
                            let mut drain_write_conflict = false;
                            if let Some(aw) = hit_array_way {
                                let smask = pure::sector_mask(
                                    off,
                                    req.size as usize,
                                    req.use_bank_map,
                                    &req.bank_map,
                                );
                                let mut sec = 0usize;
                                while sec < 4 {
                                    if smask.wrapping_shr(sec as u32) & 1 != 0 {
                                        let bank = pure::bank_id(index, aw, sec, NUM_SETS, ASSOC);
                                        if bank < 128 && reserved_fast_mask[bank] {
                                            fast_conflict = true;
                                        }
                                        if bank < 128 && reserved_pool_mask[bank] {
                                            pool_conflict = true;
                                        }
                                        if bank < 128 && promoted_drain_mask[bank] {
                                            drain_write_conflict = true;
                                        }
                                        let mut ci = 0usize;
                                        while ci < indep_claimed_count {
                                            let (cb, cl, cs) = indep_claimed[ci];
                                            if cb == bank && !(cl == la && cs == sec) {
                                                indep_conflict = true;
                                            }
                                            ci += 1;
                                        }
                                        // Fill write grant (0.2 1RW,
                                        // 3.8): a refill granted in
                                        // Phase A writes every sector
                                        // bank of its victim way; a
                                        // resident read naming one
                                        // defers and counts toward
                                        // MaxDeferrals promotion, and
                                        // retries against the
                                        // published line. A fill that
                                        // lost Phase A to a prior
                                        // reservation writes nothing
                                        // this cycle, so it bars no
                                        // independent read here.
                                        if let Some(rf) = refill_opt {
                                            if !refill_suppress {
                                                let rf_index = pure::extract_index(
                                                    rf.line_addr, NUM_SETS,
                                                );
                                                let mut rsec = 0usize;
                                                while rsec < 4 {
                                                    if pure::bank_id(
                                                        rf_index,
                                                        refill_victim_way,
                                                        rsec,
                                                        NUM_SETS,
                                                        ASSOC,
                                                    ) == bank
                                                    {
                                                        fill_write_conflict = true;
                                                    }
                                                    rsec += 1;
                                                }
                                            }
                                        }
                                    }
                                    sec += 1;
                                }
                            }
                            let bank_defer = hit_array_way.is_some()
                                && (fast_conflict
                                    || indep_conflict
                                    || fill_write_conflict
                                    || drain_write_conflict
                                    || (pool_conflict && !promoted_load));
                            if (hit || (fm & span) == span) && bank_defer {
                                pure::maint_q_push(
                                    &mut work_maint_q[pure::tag_bank(index)],
                                    MAINT_INDEP,
                                    li as u8,
                                );
                                ram_perf.data_bank_deferrals =
                                    ram_perf.data_bank_deferrals.wrapping_add(1);
                                if work_held_load_defer[li] < L1D_MAX_DEFERRALS {
                                    work_held_load_defer[li] += 1;
                                }
                                if let Some(aw) = hit_array_way {
                                    let smask = pure::sector_mask(
                                        off,
                                        req.size as usize,
                                        req.use_bank_map,
                                        &req.bank_map,
                                    );
                                    let mut sec = 0usize;
                                    while sec < 4 {
                                        if smask.wrapping_shr(sec as u32) & 1 != 0
                                            && indep_deferred_count < 16
                                        {
                                            indep_deferred_banks[indep_deferred_count] =
                                                pure::bank_id(index, aw, sec, NUM_SETS, ASSOC);
                                            indep_deferred_count += 1;
                                        }
                                        sec += 1;
                                    }
                                }
                            } else if hit || (fm & span) == span {
                                if self.state_fifo_count.wrapping_add(fifo_push_count) < RESP_DEPTH
                                {
                                    let fresh = pure::overlay_lines(&base_line, &fd, fm);
                                    let val = pure::extract_bytes(&fresh, off, req.size as usize);
                                    let beat = if req.use_bank_map {
                                        pure::extract_beat_bytes(&fresh, &req.bank_map)
                                    } else {
                                        DCACHE_BEAT_ZERO
                                    };
                                    fifo_push[fifo_push_count] = RespEntry {
                                        chan: CHAN_LOAD,
                                        tid: req.tid,
                                        key: req.idx,
                                        is_frag1: req.is_frag1,
                                        data: val,
                                        beat_data: beat,
                                        exok: false,
                                        fault: 0,
                                        cflow_hint: req.cflow_hint,
                                        retry: false,
                                        age: 0,
                                    };
                                    fifo_push_count = fifo_push_count.wrapping_add(1);
                                    if let Some(aw) = hit_array_way {
                                        if touch_count < L1D_TOUCH_CAP {
                                            touches[touch_count] = TouchOp { index, way: aw };
                                            touch_count = touch_count.wrapping_add(1);
                                        }
                                        // Claim the read banks for this
                                        // cycle (P.1 pool reads defer).
                                        let smask = pure::sector_mask(
                                            off,
                                            req.size as usize,
                                            req.use_bank_map,
                                            &req.bank_map,
                                        );
                                        let mut sec = 0usize;
                                        while sec < 4 {
                                            if smask.wrapping_shr(sec as u32) & 1 != 0 {
                                                // Only requested sectors
                                                // activate (spec 2.1).
                                                let bank = pure::bank_id(
                                                    index, aw, sec, NUM_SETS, ASSOC,
                                                );
                                                ram_perf.data_sector_reads = ram_perf
                                                    .data_sector_reads
                                                    .wrapping_add(1);
                                                if !pure::claim_data_read(
                                                    &mut ram_ledger, bank, la, sec,
                                                )
                                                {
                                                    ram_perf.ram_port_conflicts = ram_perf
                                                        .ram_port_conflicts
                                                        .wrapping_add(1);
                                                }
                                                if indep_claimed_count < 16 {
                                                    indep_claimed[indep_claimed_count] =
                                                        (bank, la, sec);
                                                    indep_claimed_count += 1;
                                                }
                                            }
                                            sec += 1;
                                        }
                                    }
                                    work_loads[li] = None;
                                    work_held_load_defer[li] = 0;
                                } else if let Some(aw) = hit_array_way {
                                    pure::maint_q_push(
                                        &mut work_maint_q[pure::tag_bank(index)],
                                        MAINT_INDEP,
                                        li as u8,
                                    );
                                    // Response storage full: the read
                                    // retries next cycle; keep a new fast
                                    // grant off its banks meanwhile.
                                    let smask = pure::sector_mask(
                                        off,
                                        req.size as usize,
                                        req.use_bank_map,
                                        &req.bank_map,
                                    );
                                    let mut sec = 0usize;
                                    while sec < 4 {
                                        if smask.wrapping_shr(sec as u32) & 1 != 0
                                            && indep_deferred_count < 16
                                        {
                                            indep_deferred_banks[indep_deferred_count] =
                                                pure::bank_id(index, aw, sec, NUM_SETS, ASSOC);
                                            indep_deferred_count += 1;
                                        }
                                        sec += 1;
                                    }
                                }
                            } else if self.l1d_pl2_load_req.rdy() {
                                if promoted_load && pl2_load_budget > 0 {
                                    self.l1d_pl2_load_req.call(L1DPL2LoadReq { space: pure::key_space(req.paddr), tid: req.tid, order: req.order,
                                        phys_addr: pure::key_pa(req.paddr),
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
                                    pl2_load_budget -= 1;
                                    self.relay_snap_alloc(
                                        &mut work_relay_snap,
                                        &req,
                                        intake_store_snap,
                                    );
                                    work_loads[li] = None;
                                    work_held_load_defer[li] = 0;
                                } else {
                                    indep_issue[li] = Some(req);
                                    indep_issue_refill[li] = true;
                                }
                            }
                        }
                    }
                }
            }
            pass += 1;
        }

        // ---- Phase B.2: Store classification (§3.2 — Sbuffer absorb, P1) ----
        // Spec 3.10: a store naming the snoop line holds until
        // the invalidation completes; its bytes then follow the
        // snoop. Beat forms also yield the PL2 store port to the
        // prerequisite drain.
        let store_snoop_blocked = match work_store {
            Some(st) => snoop_line == Some(pure::line_addr_of(st.phys_addr)),
            None => false,
        };
        if let Some(st) = if store_snoop_blocked { None } else { work_store } {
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
                if sbuf_clear && !drain_promoted && !snoop_drain_pending && self.l1d_pl2_store_req.rdy() {
                    self.l1d_pl2_store_req.call(L1DPL2StoreReq { space: pure::key_space(st.phys_addr), tid: st.tid, order: st.order, barrier: st.barrier,
                        phys_addr: pure::key_pa(st.phys_addr),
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
                // Maintenance port (3.8/4.3): INVAL/FLUSH claim
                // the bank or defer whole in the held slot;
                // CLEAN and a CLEAN/FLUSH waiting for its drain
                // reserve a queue place without claiming, and
                // the prerequisite drain yields past them.
                let mb = pure::tag_bank(pure::extract_index(la, NUM_SETS));
                let store_port_ready =
                    !drain_promoted && !snoop_drain_pending && self.l1d_pl2_store_req.rdy();
                let maint_ready = !fast_pool_maint_resv[mb]
                    && pure::maint_gate(
                        &work_maint_q[mb],
                        MAINT_STORE,
                        0,
                        work_maint_defer_store >= L1D_MAX_DEFERRALS,
                        false,
                        true,
                        ram_ledger.tag_maint[mb] || maint_pub_resv[mb],
                    );
                if st.cbo_type == CBO_INVAL {
                    if store_port_ready && maint_ready {
                        pure::maint_q_remove(
                            &mut work_maint_q[mb],
                            MAINT_STORE,
                            0,
                        );
                        work_maint_defer_store = 0;
                        sbuf_drop_idx[0] = cam_hit;
                        // Local invalidation reaction (§3.6).
                        let idx = pure::extract_index(la, NUM_SETS);
                        let tg = pure::extract_tag(la, idx_bits);
                        let mut w = 0;
                        ram_perf.tag_maint_reads = ram_perf.tag_maint_reads.wrapping_add(1);
                        if !pure::claim_tag_maint(&mut ram_ledger, idx) {
                            ram_perf.ram_port_conflicts = ram_perf.ram_port_conflicts.wrapping_add(1);
                        }
                        while w < ASSOC {
                            if self.state_tag_valid[idx][w] && self.maint_tag(idx, w) == tg {
                                if inval_count < 4 {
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
                        self.l1d_pl2_store_req.call(L1DPL2StoreReq { space: pure::key_space(st.phys_addr), tid: st.tid, order: st.order, barrier: st.barrier,
                            phys_addr: pure::key_pa(st.phys_addr),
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
                    } else {
                        pure::maint_q_push(
                            &mut work_maint_q[mb],
                            MAINT_STORE,
                            0,
                        );
                        if store_port_ready {
                            ram_perf.maint_deferrals =
                                ram_perf.maint_deferrals.wrapping_add(1);
                            if work_maint_defer_store < L1D_MAX_DEFERRALS {
                                work_maint_defer_store += 1;
                            }
                        }
                    }
                } else {
                    // CLEAN / FLUSH: drain Sbuffer entry first if present.
                    if let Some(eidx) = cam_hit {
                        sbuf_prio_idx = Some(eidx);
                        pure::maint_q_push(
                            &mut work_maint_q[mb],
                            MAINT_STORE,
                            0,
                        );
                    } else if store_port_ready
                        && (st.cbo_type == CBO_CLEAN || maint_ready)
                    {
                        pure::maint_q_remove(
                            &mut work_maint_q[mb],
                            MAINT_STORE,
                            0,
                        );
                        work_maint_defer_store = 0;
                        if st.cbo_type == CBO_FLUSH {
                            let idx = pure::extract_index(la, NUM_SETS);
                            let tg = pure::extract_tag(la, idx_bits);
                            let mut w = 0;
                            ram_perf.tag_maint_reads = ram_perf.tag_maint_reads.wrapping_add(1);
                            if !pure::claim_tag_maint(&mut ram_ledger, idx) {
                                ram_perf.ram_port_conflicts = ram_perf.ram_port_conflicts.wrapping_add(1);
                            }
                            while w < ASSOC {
                                if self.state_tag_valid[idx][w] && self.maint_tag(idx, w) == tg
                                {
                                    if inval_count < 4 {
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
                        self.l1d_pl2_store_req.call(L1DPL2StoreReq { space: pure::key_space(st.phys_addr), tid: st.tid, order: st.order, barrier: st.barrier,
                            phys_addr: pure::key_pa(st.phys_addr),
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
                    } else {
                        pure::maint_q_push(
                            &mut work_maint_q[mb],
                            MAINT_STORE,
                            0,
                        );
                        if store_port_ready && st.cbo_type == CBO_FLUSH {
                            ram_perf.maint_deferrals =
                                ram_perf.maint_deferrals.wrapping_add(1);
                            if work_maint_defer_store < L1D_MAX_DEFERRALS {
                                work_maint_defer_store += 1;
                            }
                        }
                    }
                }
            } else {
                // NONE / ZERO cacheable data store: absorb + absorb-completion (P1).
                // Blocked absorbs (full/barrier/ordered/INVAL-serialize) hold
                // in `work_store` with no response until eligible (§3.9).
                if intake_absorbs
                    && self.state_store_fifo_count.wrapping_add(store_push_count)
                        < L1D_STORE_RESP_DEPTH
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
                        tid: st.tid,
                        order: st.order,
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
                    store_push[store_push_count] = RespEntry {
                        chan: CHAN_STORE,
                        tid: st.tid,
                        key: st.idx,
                        is_frag1: st.is_frag1,
                        data: 0,
                        beat_data: DCACHE_BEAT_ZERO,
                        exok: false,
                        fault: 0,
                        cflow_hint: 0,
                        retry: false,
                        age: 0,
                    };
                    store_push_count = store_push_count.wrapping_add(1);
                    work_store = None;
                }
            }
        }

        // ---- Phase B.5: PL2 load/store response relay (§3.5) ----
        // The overlay comes from the per-WAIT / per-issue
        // selected-byte snapshot maintained at absorb, drain,
        // drop and expiry, merged with this cycle's rank-1
        // intake store: no Sbuffer CAM or line-wide fresh mux
        // in the relay cycle (spec 4.2). The full fresh lookup
        // remains only as the named rare fallback: a host
        // patch since capture, echo fields that do not match
        // the demand's selection, or a full independent
        // snapshot table at issue.
        // Relay up to R PL2 load responses in arrival order
        // (spec 1.10 intake width R); a response that cannot
        // relay this cycle stays held, never dropped.
        let mut pl2i = 0usize;
        while pl2i < N_RD {
            if let Some(lr) = work_pl2_loads[pl2i] {
                // A paired demand waiting on PL2 consumes its reserved
                // pool entry first (spec 2.5/3.5); the key is
                // (idx, is_frag1, cflow_hint) and the pool entry holds
                // the tid the PL2 port does not carry yet.
                let mut paired_at: Option<usize> = None;
                let mut pi = 0usize;
                while pi < RESP_DEPTH {
                    let e = work_paired_pool[pi];
                    if e.valid
                        && e.state == DEMAND_WAIT_PL2
                        && e.idx == lr.idx
                        && e.is_frag1 == lr.is_frag1
                        && e.cflow_hint == lr.cflow_hint
                    {
                        paired_at = Some(pi);
                        break;
                    }
                    pi += 1;
                }
                if let Some(at) = paired_at {
                    if snoop_line == Some(pure::line_addr_of(lr.phys_addr)) && lr.fault == 0 {
                        // Spec 3.10: a demand that loses its copy
                        // before result selection discards the stale
                        // data and retries locally after release.
                        let mut dem = work_paired_pool[at];
                        dem.state = DEMAND_LOCAL;
                        dem.due_in = 2;
                        dem.fast = false;
                        dem.payload_valid = false;
                        dem.relay_valid = false;
                        work_paired_pool[at] = dem;
                        work_pl2_loads[pl2i] = None;
                    } else {
                        let mut dem = work_paired_pool[at];
                        let snap_ok = dem.relay_valid
                            && dem.payload_patch_gen == self.state_patch_gen
                            && lr.phys_addr == dem.paddr
                            && lr.size == dem.size
                            && lr.use_bank_map == dem.use_bank_map
                            && (!lr.use_bank_map || lr.bank_map == dem.bank_map);
                        let (data, beat_data) = if lr.fault != 0 {
                            (0, DCACHE_BEAT_ZERO)
                        } else if snap_ok {
                            let (sd, sb, sc, bc, _) = pure::relay_merge_store(
                                dem.data,
                                dem.beat_data,
                                dem.relay_scalar_cover,
                                dem.payload_cover,
                                dem.relay_ttl,
                                dem.paddr,
                                dem.size,
                                dem.use_bank_map,
                                &dem.bank_map,
                                intake_store_snap,
                                3,
                            );
                            pure::relay_overlay(
                                lr.data,
                                lr.beat_data,
                                dem.size,
                                dem.use_bank_map,
                                sd,
                                sb,
                                sc,
                                bc,
                            )
                        } else {
                            let (fd, fm) = pure::sbuf_fresh(
                                pure::line_addr_of(lr.phys_addr),
                                &self.state_recent_drain,
                                &self.state_sbuf,
                                intake_store_snap,
                            );
                            (
                                pure::overlay_payload(lr.data, lr.phys_addr, lr.size as usize, &fd, fm),
                                if lr.use_bank_map {
                                    pure::overlay_beat_bytes(lr.beat_data, &lr.bank_map, &fd, fm)
                                } else {
                                    DCACHE_BEAT_ZERO
                                },
                            )
                        };
                        dem.state = DEMAND_RESULT;
                        dem.due_in = 2;
                        dem.fast = false;
                        dem.payload_valid = false;
                        dem.relay_valid = false;
                        dem.data = data;
                        dem.beat_data = beat_data;
                        dem.fault = lr.fault;
                        dem.exok = lr.exok;
                        work_paired_pool[at] = dem;
                        work_pl2_loads[pl2i] = None;
                    }
                } else if self.state_fifo_count.wrapping_add(fifo_push_count) < RESP_DEPTH {
                    // §3.5: the Sbuffer overlay applies to a successful
                    // cacheable load. An NC/IO/exclusive response (§3.1
                    // bypass class, matched by issued key) relays the
                    // system bytes unmodified.
                    let mut bypass_at: Option<usize> = None;
                    let mut bi = 0;
                    while bi < L1D_BYPASS_DEPTH {
                        let be = bypass_snapshot[bi];
                        if be.valid && be.tid == lr.tid && be.idx == lr.idx && be.is_frag1 == lr.is_frag1 {
                            bypass_at = Some(bi);
                            break;
                        }
                        bi += 1;
                    }
                    let mut snap_at: Option<usize> = None;
                    let mut si2 = 0;
                    while si2 < L1D_RELAY_SNAP_DEPTH {
                        let se = self.state_relay_snap[si2];
                        if se.valid && se.tid == lr.tid && se.idx == lr.idx && se.is_frag1 == lr.is_frag1 {
                            snap_at = Some(si2);
                            break;
                        }
                        si2 += 1;
                    }
                    let overlay = lr.fault == 0 && bypass_at.is_none();
                    let snap_ok = match snap_at {
                        Some(sa) => {
                            let se = self.state_relay_snap[sa];
                            se.patch_gen == self.state_patch_gen
                                && lr.phys_addr == se.paddr
                                && lr.size == se.size
                                && lr.use_bank_map == se.use_bank_map
                                && (!lr.use_bank_map || lr.bank_map == se.bank_map)
                        }
                        None => false,
                    };
                    let (data, beat_data) = if lr.fault != 0 {
                        (0, DCACHE_BEAT_ZERO)
                    } else if !overlay {
                        (
                            lr.data,
                            if lr.use_bank_map {
                                lr.beat_data
                            } else {
                                DCACHE_BEAT_ZERO
                            },
                        )
                    } else if snap_ok {
                        let se = self.state_relay_snap[snap_at.unwrap_or(0)];
                        let (sd, sb, sc, bc, _) = pure::relay_merge_store(
                            se.data,
                            se.beat_data,
                            se.scalar_cover,
                            se.beat_cover,
                            se.relay_ttl,
                            se.paddr,
                            se.size,
                            se.use_bank_map,
                            &se.bank_map,
                            intake_store_snap,
                            3,
                        );
                        pure::relay_overlay(
                            lr.data,
                            lr.beat_data,
                            se.size,
                            se.use_bank_map,
                            sd,
                            sb,
                            sc,
                            bc,
                        )
                    } else {
                        let (fd, fm) = pure::sbuf_fresh(
                            pure::line_addr_of(lr.phys_addr),
                            &self.state_recent_drain,
                            &self.state_sbuf,
                            intake_store_snap,
                        );
                        (
                            pure::overlay_payload(lr.data, lr.phys_addr, lr.size as usize, &fd, fm),
                            if lr.use_bank_map {
                                pure::overlay_beat_bytes(lr.beat_data, &lr.bank_map, &fd, fm)
                            } else {
                                DCACHE_BEAT_ZERO
                            },
                        )
                    };
                    if let Some(bs) = bypass_at {
                        work_bypass[bs].valid = false;
                    }
                    if let Some(sa) = snap_at {
                        work_relay_snap[sa].valid = false;
                    }
                    fifo_push[fifo_push_count] = RespEntry {
                        chan: CHAN_LOAD,
                                            tid: lr.tid,
                        key: lr.idx,
                        is_frag1: lr.is_frag1,
                        data,
                        beat_data,
                        exok: lr.exok,
                        fault: lr.fault,
                        cflow_hint: lr.cflow_hint,
                        retry: false,
                        age: 0,
                    };
                    fifo_push_count = fifo_push_count.wrapping_add(1);
                    work_pl2_loads[pl2i] = None;
                }
            }
            pl2i += 1;
        }
        if let Some(sr) = work_pl2_store {
            if self.state_store_fifo_count.wrapping_add(store_push_count) < L1D_STORE_RESP_DEPTH {
                store_push[store_push_count] = RespEntry {
                    chan: CHAN_STORE,
                        tid: sr.tid,
                    key: sr.idx,
                    is_frag1: sr.is_frag1,
                    data: 0,
                    beat_data: DCACHE_BEAT_ZERO,
                    // Spec 3.5: pass the PL2 exclusive verdict
                    // through unmodified.
                    exok: sr.exok,
                    fault: sr.fault,
                    cflow_hint: 0,
                    retry: false,
                    age: 0,
                };
                store_push_count = store_push_count.wrapping_add(1);
                work_pl2_store = None;
            }
        }

        // ---- Phase B.6: CacheCtrl CBO reaction (§3.6 dual trigger) ----
        // Spec 3.10 serialization: maintenance naming the snoop
        // line waits for the invalidation, so it cannot drop the
        // buffered store the snoop must retain.
        let ctrl_snoop_blocked = match work_ctrl {
            Some(cmd) => snoop_line == Some(pure::line_addr_of(cmd.line_addr)),
            None => false,
        };
        if let Some(cmd) = if ctrl_snoop_blocked { None } else { work_ctrl } {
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
            // Maintenance port (3.8/4.3), as for the store
            // trigger: INVAL/FLUSH claim or defer whole in
            // the held slot (no drop, no ack on a loss);
            // CLEAN and a drain-waiting CLEAN/FLUSH reserve
            // a queue place and yield to the prerequisite.
            let mb = pure::tag_bank(pure::extract_index(la, NUM_SETS));
            let maint_ready = !fast_pool_maint_resv[mb]
                && pure::maint_gate(
                    &work_maint_q[mb],
                    MAINT_CTRL,
                    0,
                    work_maint_defer_ctrl >= L1D_MAX_DEFERRALS,
                    false,
                    true,
                    ram_ledger.tag_maint[mb] || maint_pub_resv[mb],
                );
            if cmd.op == CBO_INVAL && !maint_ready {
                pure::maint_q_push(
                    &mut work_maint_q[mb],
                    MAINT_CTRL,
                    0,
                );
                ram_perf.maint_deferrals = ram_perf.maint_deferrals.wrapping_add(1);
                if work_maint_defer_ctrl < L1D_MAX_DEFERRALS {
                    work_maint_defer_ctrl += 1;
                }
            } else if cmd.op == CBO_INVAL {
                pure::maint_q_remove(
                    &mut work_maint_q[mb],
                    MAINT_CTRL,
                    0,
                );
                work_maint_defer_ctrl = 0;
                if cam_hit.is_some() {
                    sbuf_drop_idx[1] = cam_hit;
                }
                let idx = pure::extract_index(la, NUM_SETS);
                let tg = pure::extract_tag(la, idx_bits);
                let mut w = 0;
                ram_perf.tag_maint_reads = ram_perf.tag_maint_reads.wrapping_add(1);
                if !pure::claim_tag_maint(&mut ram_ledger, idx) {
                    ram_perf.ram_port_conflicts = ram_perf.ram_port_conflicts.wrapping_add(1);
                }
                while w < ASSOC {
                    if self.state_tag_valid[idx][w] && self.maint_tag(idx, w) == tg {
                        if inval_count < 4 {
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
                pure::maint_q_push(
                    &mut work_maint_q[mb],
                    MAINT_CTRL,
                    0,
                );
            } else if cmd.op == CBO_FLUSH && !maint_ready {
                pure::maint_q_push(
                    &mut work_maint_q[mb],
                    MAINT_CTRL,
                    0,
                );
                ram_perf.maint_deferrals = ram_perf.maint_deferrals.wrapping_add(1);
                if work_maint_defer_ctrl < L1D_MAX_DEFERRALS {
                    work_maint_defer_ctrl += 1;
                }
            } else {
                pure::maint_q_remove(
                    &mut work_maint_q[mb],
                    MAINT_CTRL,
                    0,
                );
                work_maint_defer_ctrl = 0;
                if cmd.op == CBO_FLUSH {
                    let idx = pure::extract_index(la, NUM_SETS);
                    let tg = pure::extract_tag(la, idx_bits);
                    let mut w = 0;
                    ram_perf.tag_maint_reads = ram_perf.tag_maint_reads.wrapping_add(1);
                    if !pure::claim_tag_maint(&mut ram_ledger, idx) {
                        ram_perf.ram_port_conflicts = ram_perf.ram_port_conflicts.wrapping_add(1);
                    }
                    while w < ASSOC {
                        if self.state_tag_valid[idx][w] && self.maint_tag(idx, w) == tg {
                            if inval_count < 4 {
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
        // The staged slot's sectors are prepared here (freshest
        // overlay applied); `written_sectors` becomes all
        // sectors and commit publishes under the 2.8 gate.
        let refill_commit = match refill_opt {
            Some(rf) if staged_fill.valid && !staged_fill.suppressed => {
                let mut base = staged_fill.line_data;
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
                // Recent-drain bytes already overlay `base` above under the
                // dropped-line guard; passing them again here would resurrect
                // a same-cycle INVAL drop, so this call takes an empty set.
                let (fd, fm) = pure::sbuf_fresh(rf_la, &[SBUF_ENTRY_EMPTY; 2], &self.state_sbuf, intake_store_snap);
                Some(StagedFillSlot {
                    valid: true,
                    line_addr: rf_la,
                    line_data: pure::overlay_lines(&base, &fd, fm),
                    way: staged_fill.way,
                    written_sectors: L1D_SECTOR_MASK_ALL,
                    suppressed: false,
                })
            }
            _ => None,
        };

        if let Some(slot) = refill_commit {
            // Publication claims, scan cycle: tag write to
            // every lane replica and one data write per
            // written sector (spec 2.1/3.4). The maintenance
            // replica write arbitrates next cycle (0.2): the
            // victim scan already read that bank this cycle.
            // A lane reading the publication bank this cycle
            // defers its replica write (below).
            let index = pure::extract_index(slot.line_addr, NUM_SETS);
            // A lane prologue accepted this cycle on the
            // publication bank keeps its tag read; that lane
            // replica write defers to the maintenance-write
            // cycle (0.2). Later prologues block at intake
            // while the tag update is in flight (3.8).
            for pro in self.pending_paired_prologue.as_slice() {
                if pro.lane < N_RD
                    && pure::tag_bank(pure::extract_index(pro.vaddr, NUM_SETS))
                        == pure::tag_bank(index)
                {
                    refill_lane_defer |= 1u8.wrapping_shl(pro.lane as u32);
                }
            }
            ram_perf.tag_replica_writes = ram_perf.tag_replica_writes.wrapping_add(
                (N_RD - refill_lane_defer.count_ones() as usize) as u64,
            );
            next_maint_pub = MaintPubSlot {
                valid: true,
                line_addr: slot.line_addr,
                way: slot.way,
                lane_mask: refill_lane_defer,
                defer: 0,
            };
            let mut sec = 0usize;
            while sec < L1D_SECTORS_PER_LINE {
                if (slot.written_sectors >> sec) & 1 != 0 {
                    ram_perf.data_sector_writes =
                        ram_perf.data_sector_writes.wrapping_add(1);
                    let bank = pure::bank_id(index, slot.way, sec, NUM_SETS, ASSOC);
                    if !pure::claim_data_write(&mut ram_ledger, bank) {
                        ram_perf.ram_port_conflicts =
                            ram_perf.ram_port_conflicts.wrapping_add(1);
                    }
                }
                sec += 1;
            }
        }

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
        let mut drain_candidate: Option<usize> = None;
        // Selected drain deferred whole by bank arbitration
        // this cycle (spec 0.2/3.8); counts one eligible
        // loss below and marks the entry attempted, so a
        // snoop prerequisite waits for its retry.
        let mut drain_bank_deferred: Option<usize> = None;
        // Selected drain deferred whole by the maintenance
        // port (spec 3.8/4.3); same accounting as a bank loss.
        let mut drain_maint_deferred: Option<usize> = None;
        if any_drainable {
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
            let mut promoted_victim: Option<usize> = None;
            let mut promoted_stamp = u64::MAX;
            let mut vi = 0;
            while vi < NUM_SBUF {
                if drainable[vi]
                    && self.state_sbuf_defer[vi] >= L1D_MAX_DEFERRALS
                    && self.state_sbuf[vi].stamp < promoted_stamp
                {
                    promoted_victim = Some(vi);
                    promoted_stamp = self.state_sbuf[vi].stamp;
                }
                vi += 1;
            }
            // Spec 3.10: the prerequisite drain for a live snoop
            // precedes maintenance, promotion and age order; a
            // simultaneous grant gives the drain precedence.
            let snoop_victim = match snoop_sbuf_idx {
                Some(v) if drainable[v] && self.state_sbuf_attempted[v] => Some(v),
                _ => None,
            };
            let victim = match snoop_victim {
                Some(v) => v,
                None => match promoted_victim {
                    Some(v) => v,
                    None => match sbuf_prio_idx {
                        Some(p) if drainable[p] => p,
                        _ => oldest_eligible,
                    },
                },
            };
            drain_candidate = Some(victim);
            // Maintenance port (3.8/4.3): the merge-way scan
            // claims the bank or the drain defers whole (no
            // PL2 transfer, payload retained, exactly once).
            // A prerequisite drain -- for a snoop or for a
            // CLEAN/FLUSH waiting on it -- bypasses the queue
            // head it yields to; a pending INVAL naming the
            // entry serializes ahead of the drain, so its
            // discard cannot be overtaken by a deferred INVAL.
            let drain_mb = pure::tag_bank(pure::extract_index(
                self.state_sbuf[victim].line_addr,
                NUM_SETS,
            ));
            let inval_pending_same = match work_store {
                Some(st) => {
                    st.cbo_type == CBO_INVAL
                        && pure::line_addr_of(st.phys_addr)
                            == self.state_sbuf[victim].line_addr
                }
                None => false,
            } || match work_ctrl {
                Some(cmd) => {
                    cmd.op == CBO_INVAL
                        && pure::line_addr_of(cmd.line_addr)
                            == self.state_sbuf[victim].line_addr
                }
                None => false,
            };
            let drain_head_class = if work_maint_q[drain_mb].count > 0 {
                work_maint_q[drain_mb].entries[0].class
            } else {
                MAINT_FILL
            };
            let drain_maint_ready = !fast_pool_maint_resv[drain_mb]
                && pure::maint_gate(
                    &work_maint_q[drain_mb],
                    MAINT_DRAIN,
                    victim as u8,
                    self.state_sbuf_defer[victim] >= L1D_MAX_DEFERRALS,
                    snoop_victim == Some(victim)
                        || sbuf_prio_idx == Some(victim)
                        || (promoted_victim == Some(victim)
                            && drain_head_class == MAINT_DRAIN),
                    false,
                    ram_ledger.tag_maint[drain_mb] || maint_pub_resv[drain_mb],
                );
            if store_beat_used || !self.l1d_pl2_store_req.rdy() {
                pure::maint_q_push(
                    &mut work_maint_q[drain_mb],
                    MAINT_DRAIN,
                    victim as u8,
                );
            } else if (inval_pending_same && snoop_victim.is_none()) || !drain_maint_ready {
                drain_maint_deferred = Some(victim);
                ram_perf.maint_deferrals = ram_perf.maint_deferrals.wrapping_add(1);
                pure::maint_q_push(
                    &mut work_maint_q[drain_mb],
                    MAINT_DRAIN,
                    victim as u8,
                );
            } else {
            pure::maint_q_remove(
                &mut work_maint_q[drain_mb],
                MAINT_DRAIN,
                victim as u8,
            );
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
            // Merge-way scan before the PL2 transfer: the
            // masked merge banks are arbitrated first
            // (spec 0.2 1RW, 3.8).
            // A merge bank naming a granted fast/pool read
            // (a promoted pool entry), a granted independent
            // read or
            // this cycle's refill write defers the drain
            // whole: no PL2 transfer issues, the entry
            // retains its payload (including a same-cycle
            // absorb, which commits into it) and retries
            // next cycle, exactly once. A drain with no
            // resident merge way writes no data bank and
            // always issues. Promotion bars younger grants
            // from these banks (see promoted_drain_mask),
            // so the deferral is bounded.
            let idx = pure::extract_index(e.line_addr, NUM_SETS);
            let tg = pure::extract_tag(e.line_addr, idx_bits);
            let mut mi: Option<usize> = None;
            ram_perf.tag_maint_reads = ram_perf.tag_maint_reads.wrapping_add(1);
            if !pure::claim_tag_maint(&mut ram_ledger, idx) {
                ram_perf.ram_port_conflicts = ram_perf.ram_port_conflicts.wrapping_add(1);
            }
            let mut mw = 0usize;
            let mut w = 0;
            while w < ASSOC {
                if self.state_tag_valid[idx][w] && self.maint_tag(idx, w) == tg {
                    mi = Some(idx);
                    mw = w;
                    break;
                }
                w += 1;
            }
            let mut drain_bank_conflict = false;
            if let Some(mi2) = mi {
                let mut sec = 0usize;
                while sec < L1D_SECTORS_PER_LINE {
                    if (eff_mask >> (sec * L1D_SECTOR_BYTES)) & 0xFFFF != 0 {
                        let bank = pure::bank_id(mi2, mw, sec, NUM_SETS, ASSOC);
                        if bank < 128
                            && (reserved_fast_mask[bank]
                                || reserved_pool_mask[bank]
                                || ram_ledger.data_read[bank].is_some()
                                || ram_ledger.data_write[bank])
                        {
                            drain_bank_conflict = true;
                        }
                    }
                    sec += 1;
                }
            }
            if drain_bank_conflict {
                drain_bank_deferred = Some(victim);
                pure::maint_q_push(
                    &mut work_maint_q[drain_mb],
                    MAINT_DRAIN,
                    victim as u8,
                );
                ram_perf.data_bank_deferrals =
                    ram_perf.data_bank_deferrals.wrapping_add(1);
            } else {
                self.l1d_pl2_store_req.call(L1DPL2StoreReq { space: pure::key_space(e.line_addr), tid: e.tid, order: e.order, barrier: e.ordered,
                    phys_addr: pure::key_pa(e.line_addr),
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
                sbuf_drain = Some(DrainOp {
                    entry_idx: victim,
                    merge_index: mi,
                    merge_way: mw,
                    line_data: eff_data,
                    line_mask: eff_mask,
                });
                if let Some(mi2) = mi {
                    // Masked merge activates only selected sectors.
                    let mut sec = 0usize;
                    while sec < L1D_SECTORS_PER_LINE {
                        if (eff_mask >> (sec * L1D_SECTOR_BYTES)) & 0xFFFF != 0 {
                            ram_perf.data_sector_writes =
                                ram_perf.data_sector_writes.wrapping_add(1);
                            let bank = pure::bank_id(mi2, mw, sec, NUM_SETS, ASSOC);
                            if !pure::claim_data_write(&mut ram_ledger, bank) {
                                ram_perf.ram_port_conflicts =
                                    ram_perf.ram_port_conflicts.wrapping_add(1);
                            }
                        }
                        sec += 1;
                    }
                }
            }
            }
        }
        // Stalled-drain marking (3.10): the selected drain that
        // could not present is the prerequisite a later snoop
        // waits for. Issued, dropped and reallocated entries
        // clear.
        {
            let mut di = 0usize;
            while di < NUM_SBUF {
                let dropped = sbuf_drop_idx[0] == Some(di) || sbuf_drop_idx[1] == Some(di);
                if dropped || !self.state_sbuf[di].valid {
                    work_sbuf_attempted[di] = false;
                }
                di += 1;
            }
            if let Some(ab) = sbuf_absorb {
                if ab.alloc {
                    work_sbuf_attempted[ab.entry_idx] = false;
                }
            }
            match (drain_candidate, sbuf_drain) {
                (Some(c), None) => work_sbuf_attempted[c] = true,
                (Some(c), Some(_)) => work_sbuf_attempted[c] = false,
                _ => {}
            }
        }

        // MaxDeferrals accounting (3.8): a drainable entry that
        // loses the PL2 store port to maintenance, an ordered
        // form or another drain, or loses bank arbitration to
        // a prior reservation, a granted read or a fill write,
        // counts one eligible loss. A stalled sink is not a
        // loss; the issued and dropped entries clear.
        {
            let mut di = 0usize;
            while di < NUM_SBUF {
                let dropped = sbuf_drop_idx[0] == Some(di) || sbuf_drop_idx[1] == Some(di);
                let issued = match sbuf_drain {
                    Some(dr) => dr.entry_idx == di,
                    None => false,
                };
                if dropped || !self.state_sbuf[di].valid || issued {
                    next_sbuf_defer[di] = 0;
                } else if drainable[di]
                    && (store_beat_used
                        || sbuf_drain.is_some()
                        || drain_bank_deferred == Some(di)
                        || drain_maint_deferred == Some(di))
                {
                    if self.state_sbuf_defer[di] < L1D_MAX_DEFERRALS {
                        next_sbuf_defer[di] = self.state_sbuf_defer[di] + 1;
                    }
                }
                di += 1;
            }
        }

        // ---- Phase B.7: Snoop invalidation (spec 3.10) ----
        // Applies once any prerequisite drain has reached PL2:
        // a drain-selected entry that PL2 has not accepted
        // (stalled drain) goes first, with drain precedence on
        // a simultaneous grant. An unsent buffered store is
        // retained untouched and follows the snoop; it is never
        // discarded. Older ordered drains complete through the
        // ordinary drain order before a stalled entry can be
        // selected.
        let mut snoop_ack_push: Option<SnoopInvAck> = None;
        let mut snoop_ack_push_wait = 0usize;
        if work_snoop.valid {
            let sla = work_snoop.line_addr;
            let drain_issued_here = match (snoop_sbuf_idx, sbuf_drain) {
                (Some(ei), Some(dr)) => dr.entry_idx == ei,
                _ => false,
            };
            let entry_dropped_here = match snoop_sbuf_idx {
                Some(ei) => sbuf_drop_idx[0] == Some(ei) || sbuf_drop_idx[1] == Some(ei),
                None => false,
            };
            let prerequisite_stalled = match snoop_sbuf_idx {
                Some(ei) => work_sbuf_attempted[ei] && !drain_issued_here,
                None => false,
            };
            // Maintenance port (3.8/4.3): waiting for the
            // prerequisite drain reserves a queue place and
            // yields the port to that drain; otherwise the
            // invalidation scan claims the bank or defers
            // whole in the snoop slot (line still blocked,
            // no ack queued on a loss).
            let snoop_mb = pure::tag_bank(pure::extract_index(sla, NUM_SETS));
            if prerequisite_stalled && !entry_dropped_here {
                pure::maint_q_push(
                    &mut work_maint_q[snoop_mb],
                    MAINT_SNOOP,
                    0,
                );
            } else if fast_pool_maint_resv[snoop_mb]
                || !pure::maint_gate(
                    &work_maint_q[snoop_mb],
                    MAINT_SNOOP,
                    0,
                    work_maint_defer_snoop >= L1D_MAX_DEFERRALS,
                    false,
                    true,
                    ram_ledger.tag_maint[snoop_mb] || maint_pub_resv[snoop_mb],
                )
            {
                pure::maint_q_push(
                    &mut work_maint_q[snoop_mb],
                    MAINT_SNOOP,
                    0,
                );
                ram_perf.maint_deferrals = ram_perf.maint_deferrals.wrapping_add(1);
                if work_maint_defer_snoop < L1D_MAX_DEFERRALS {
                    work_maint_defer_snoop += 1;
                }
            } else {
                pure::maint_q_remove(
                    &mut work_maint_q[snoop_mb],
                    MAINT_SNOOP,
                    0,
                );
                work_maint_defer_snoop = 0;
                let idx = pure::extract_index(sla, NUM_SETS);
                let tg = pure::extract_tag(sla, idx_bits);
                let mut departed_way: Option<usize> = None;
                ram_perf.tag_maint_reads = ram_perf.tag_maint_reads.wrapping_add(1);
                if !pure::claim_tag_maint(&mut ram_ledger, idx) {
                    ram_perf.ram_port_conflicts = ram_perf.ram_port_conflicts.wrapping_add(1);
                }
                let mut w = 0;
                while w < ASSOC {
                    if self.state_tag_valid[idx][w] && self.maint_tag(idx, w) == tg {
                        departed_way = Some(w);
                        break;
                    }
                    w += 1;
                }
                // Spec 3.7/3.10 departure notice: a resident
                // line leaves exactly once, so exactly one
                // notice queues for it. A same-cycle second
                // cause (a refill replacing the snoop line)
                // already staged that notice in `evict_push`;
                // the snoop shares it instead of duplicating.
                // Only this cycle's staging deduplicates: an
                // older queued notice for the same address is
                // a distinct earlier departure. With no room
                // in the staging cap or the notice queue the
                // invalidation itself defers (slot held, line
                // still blocked, ack not queued) rather than
                // dropping the notice; the queue drains
                // independently, so completion backpressures.
                let mut notice_at: Option<usize> = None;
                if departed_way.is_some() {
                    let mut ei = 0;
                    while ei < evict_push_count {
                        if evict_push[ei] == sla {
                            notice_at = Some(ei);
                            break;
                        }
                        ei += 1;
                    }
                }
                // Notice transfers ahead of this ack: the
                // queued notices (less this cycle's Phase C
                // pop, which cannot carry a notice staged
                // this cycle) plus this cycle's staging ahead
                // of the shared/new notice, plus the notice
                // itself. The ack emits only after that many
                // transfers, i.e. after CacheCtrl accepts the
                // notice (3.10). An absent line owes no notice
                // and its ack is ungated; PL2 supplies its LSQ
                // event through CacheCtrl.
                let evict_pop_here =
                    self.state_evict_count > 0 && self.evict_notify.rdy();
                let queued_ahead = self
                    .state_evict_count
                    .wrapping_sub(if evict_pop_here { 1 } else { 0 });
                let notice_room = match (departed_way, notice_at) {
                    (None, _) => true,
                    (Some(_), Some(_)) => true,
                    (Some(_), None) => {
                        evict_push_count < L1D_EVICT_STAGE_CAP
                            && queued_ahead.wrapping_add(evict_push_count)
                                < L1D_EVICT_Q_DEPTH
                            && inval_count < 4
                    }
                };
                if notice_room {
                    let departed =
                        departed_way.is_some() || work_snoop.departed_shared;
                    if departed_way.is_none() && work_snoop.departed_shared {
                        // The shared notice was staged by the
                        // fill in an earlier cycle: the ack
                        // waits only for that notice to
                        // transfer, if it has not already.
                        let mut pos = 0usize;
                        while pos < self.state_evict_count {
                            let at = self
                                .state_evict_head
                                .wrapping_add(pos)
                                % L1D_EVICT_Q_DEPTH;
                            if self.state_evict_data[at] == sla {
                                snoop_ack_push_wait = pos
                                    .wrapping_add(1)
                                    .wrapping_sub(if evict_pop_here {
                                        1
                                    } else {
                                        0
                                    });
                            }
                            pos += 1;
                        }
                    }
                    if let Some(dw) = departed_way {
                        if inval_count < 4 {
                            invals[inval_count] = InvalOp { index: idx, way: dw };
                            inval_count = inval_count.wrapping_add(1);
                        }
                        // A full invalidation staging with a
                        // shared notice is the refill-replacement
                        // form: the refill commit overwrites the
                        // way, so the line still leaves exactly
                        // once and `departed` stays exact.
                        let at = match notice_at {
                            Some(ei) => ei,
                            None => {
                                evict_push[evict_push_count] = sla;
                                let at = evict_push_count;
                                evict_push_count = evict_push_count.wrapping_add(1);
                                at
                            }
                        };
                        // The notice carries the snoop identity
                        // so the LSQ acceptance acknowledgment
                        // routes back to PL2 (3.10); a shared
                        // staged notice upgrades from the plain
                        // identity to this snoop's.
                        evict_push_id[at] = if work_snoop.event {
                            work_snoop.snoop_id
                        } else {
                            RELEASE_ID_NONE
                        };
                        snoop_ack_push_wait =
                            queued_ahead.wrapping_add(at).wrapping_add(1);
                    }
                    // A staged fill for the line was suppressed
                    // in Phase A; prediction validity clears
                    // with the way in commit. `departed` is
                    // exact: set only when a valid resident
                    // line was removed.
                    snoop_ack_push = Some(SnoopInvAck {
                        snoop_id: work_snoop.snoop_id,
                        departed,
                    });
                    work_snoop = SNOOP_SLOT_EMPTY;
                } else {
                    // Claimed the port but notice room refused
                    // completion: rotate to the queue tail.
                    pure::maint_q_push(
                        &mut work_maint_q[snoop_mb],
                        MAINT_SNOOP,
                        0,
                    );
                }
            }
        }

        // Granted data-bank writes this cycle (spec 0.2):
        // the refill publication sectors and the drain
        // merge sectors, already separated from every prior
        // reservation and granted independent read above.
        // Younger paired reads that were not reserved at
        // cycle start (an unreserved due pool entry, a
        // payload registration) defer against this mask
        // instead of naming a write bank.
        let mut write_bank_mask = [false; 128];
        let mut refill_write_mask = [false; 128];
        if let Some(rc) = refill_commit {
            let rc_index = pure::extract_index(rc.line_addr, NUM_SETS);
            let mut sec = 0usize;
            while sec < 4 {
                if (rc.written_sectors >> sec) & 1 != 0 {
                    let bank = pure::bank_id(rc_index, rc.way, sec, NUM_SETS, ASSOC);
                    if bank < 128 {
                        write_bank_mask[bank] = true;
                        refill_write_mask[bank] = true;
                    }
                }
                sec += 1;
            }
        }
        if let Some(dr) = sbuf_drain {
            if let Some(mi) = dr.merge_index {
                let mut sec = 0usize;
                while sec < 4 {
                    if (dr.line_mask >> (sec * L1D_SECTOR_BYTES)) & 0xFFFF != 0 {
                        let bank = pure::bank_id(mi, dr.merge_way, sec, NUM_SETS, ASSOC);
                        if bank < 128 {
                            write_bank_mask[bank] = true;
                        }
                    }
                    sec += 1;
                }
            }
        }

        // Shared load-response width (spec 1.6): paired
        // presentations and independent FIFO emissions together
        // transfer at most R load results per cycle. Paired
        // demands present first; an independent result aged to
        // `L1D_MAX_DEFERRALS` reserves one slot against them so
        // paired traffic cannot starve it.
        let mut paired_resp_count = 0usize;
        let paired_resp_budget = {
            let mut aged = false;
            let mut k = 0usize;
            while k < self.state_fifo_count {
                let e = self.state_fifo_data[self.state_fifo_head.wrapping_add(k) % RESP_DEPTH];
                if e.chan == CHAN_LOAD && e.age >= L1D_MAX_DEFERRALS {
                    aged = true;
                }
                k += 1;
            }
            if aged && N_RD > 1 {
                N_RD - 1
            } else {
                N_RD
            }
        };
        // ---- Phase P: Paired VA/PA load pipeline (spec 3.3/4.2) ----
        // Pool service first (entries in state at cycle start),
        // then C3 status, C2 arbitration, C1 continuation and C0
        // prologue intake, so allocations made this cycle are not
        // serviced until a later cycle and predictor training this
        // cycle suppresses a same-set prologue prediction (2.9).
        {
            // P.1 Response-pool service: registered rank order
            // (fast first, then age), reserved fast returns
            // claim their bank before recovery reads (3.8 prior
            // reservations first). One presentation per lane
            // per cycle. A due local demand presents from its
            // registered payload, merging only the rank-1
            // store absorbed this cycle; a demand without a
            // valid payload repeats the physical lookup here,
            // exactly as before the payload register existed.
            let mut lane_presented = [false; N_RD];
            let mut claimed_mask = [false; 128];
            // Banks already read this cycle by independent hits
            // and by granted C3 fast returns (0.2 1RW): pool
            // reads on those banks defer to a later cycle.
            // Granted write banks are checked separately
            // below and defer only an entry that repeats its
            // lookup; a registered payload presents from its
            // register beside the write.
            {
                let mut ci = 0usize;
                while ci < indep_claimed_count {
                    let bank = indep_claimed[ci].0;
                    if bank < 128 {
                        claimed_mask[bank] = true;
                    }
                    ci += 1;
                }
                let mut ci = 0usize;
                while ci < pipe_fast_count {
                    let bank = pipe_fast_banks[ci];
                    if bank < 128 {
                        claimed_mask[bank] = true;
                    }
                    ci += 1;
                }
            }
            let mut iter = 0usize;
            while iter < pool_order_count {
                let pi = pool_order[iter];
                iter += 1;
                let mut dem = work_paired_pool[pi];
                if dem.state == DEMAND_WAIT_PL2 {
                    continue;
                }
                if dem.state == DEMAND_NEED_PL2 {
                    if snoop_line == Some(pure::line_addr_of(dem.paddr)) {
                        // Blocked line (3.10): demand waits for
                        // release before it issues to PL2.
                        continue;
                    }
                    if pl2_load_budget > 0 && self.l1d_pl2_load_req.rdy() {
                        self.l1d_pl2_load_req.call(L1DPL2LoadReq { space: pure::key_space(dem.paddr), tid: dem.tid, order: dem.order,
                            phys_addr: pure::key_pa(dem.paddr),
                            size: dem.size,
                            idx: dem.idx,
                            is_frag1: dem.is_frag1,
                            memory_type: MEM_TYPE_CACHEABLE,
                            want_refill: true,
                            cflow_hint: dem.cflow_hint,
                            bank_map: dem.bank_map,
                            use_bank_map: dem.use_bank_map,
                            excl: false,
                        });
                        pl2_load_budget -= 1;
                        dem.state = DEMAND_WAIT_PL2;
                        dem.payload_valid = false;
                        let (rd, rb, rsc, rbc, rttl) = self.relay_capture_snap(
                            dem.paddr,
                            dem.size,
                            dem.use_bank_map,
                            &dem.bank_map,
                            intake_store_snap,
                        );
                        dem.data = rd;
                        dem.beat_data = rb;
                        dem.relay_scalar_cover = rsc;
                        dem.payload_cover = rbc;
                        dem.relay_ttl = rttl;
                        dem.payload_patch_gen = self.state_patch_gen;
                        dem.relay_valid = true;
                        work_paired_pool[pi] = dem;
                    }
                    continue;
                }
                if dem.due_in > 1 {
                    // A promoted drain reserves its merge banks
                    // against younger grants (spec 3.8): a
                    // recovery entry naming one holds its due
                    // count instead of becoming a due
                    // reservation ahead of the drain. The
                    // payload stage below still runs, so a
                    // registered payload stays maintained
                    // across the held cycle.
                    let mut hold_due = false;
                    let mut dem_write_conflict = false;
                    if dem.state == DEMAND_LOCAL && dem.hit_way_valid {
                        let set = pure::extract_index(dem.paddr, NUM_SETS);
                        let smask = pure::sector_mask(
                            pure::byte_offset(dem.paddr),
                            dem.size as usize,
                            dem.use_bank_map,
                            &dem.bank_map,
                        );
                        let mut sec = 0usize;
                        while sec < 4 {
                            if smask.wrapping_shr(sec as u32) & 1 != 0 {
                                let bank =
                                    pure::bank_id(set, dem.hit_way, sec, NUM_SETS, ASSOC);
                                if bank < 128 && promoted_drain_mask[bank] {
                                    hold_due = true;
                                }
                                if bank < 128 && write_bank_mask[bank] {
                                    dem_write_conflict = true;
                                }
                            }
                            sec += 1;
                        }
                    }
                    if hold_due
                        && (dem.bank_defer >= L1D_MAX_DEFERRALS
                            || (dem.payload_valid
                                && dem.payload_patch_gen == self.state_patch_gen))
                    {
                        // Promoted entry becomes due; the
                        // promoted drain defers against its
                        // reservation in Phase B2.
                        hold_due = false;
                    }
                    if hold_due {
                        ram_perf.data_bank_deferrals =
                            ram_perf.data_bank_deferrals.wrapping_add(1);
                        if dem.bank_defer < L1D_MAX_DEFERRALS {
                            dem.bank_defer += 1;
                        }
                    } else {
                        dem.due_in -= 1;
                    }
                    if dem.state == DEMAND_LOCAL {
                        // Payload stage for a recovery return:
                        // register the overlay result in this
                        // due-count cycle, or maintain the
                        // payload registered at C3 across it
                        // (rank-1 store merge, commit-touch
                        // invalidation), so the presentation
                        // cycle merges only its own rank-1
                        // store.
                        let la = pure::line_addr_of(dem.paddr);
                        // Maintenance port (3.8/4.3): payload
                        // registration is a physical lookup and
                        // queues like any other; a staged hit
                        // reads no tag RAM. Losing the port
                        // only moves the lookup to the
                        // presentation cycle.
                        let pool_mb =
                            pure::tag_bank(pure::extract_index(dem.paddr, NUM_SETS));
                        let pool_staged = match refill_opt {
                            Some(rf) => {
                                !refill_suppress
                                    && pure::line_addr_of(rf.line_addr) == la
                            }
                            None => false,
                        };
                        let pool_maint_ready = pool_staged
                            || (!fast_pool_maint_resv[pool_mb]
                                && pure::maint_gate(
                                    &work_maint_q[pool_mb],
                                    MAINT_POOL,
                                    pi as u8,
                                    dem.bank_defer >= L1D_MAX_DEFERRALS,
                                    false,
                                    true,
                                    ram_ledger.tag_maint[pool_mb] || maint_pub_resv[pool_mb],
                                ));
                        if dem.payload_valid {
                            if dem.payload_patch_gen != self.state_patch_gen
                                || self.payload_commit_touch(
                                    la,
                                    dem.payload_hit,
                                    dem.payload_staged,
                                    dem.payload_way_valid,
                                    dem.payload_way,
                                    snoop_line,
                                    &invals,
                                    inval_count,
                                    sbuf_drop_idx,
                                    sbuf_drain,
                                    refill_commit,
                                )
                            {
                                dem.payload_valid = false;
                            } else {
                                let (d, b, c) = pure::merge_store_selected(
                                    dem.data,
                                    dem.beat_data,
                                    dem.payload_cover,
                                    dem.paddr,
                                    dem.size,
                                    dem.use_bank_map,
                                    &dem.bank_map,
                                    intake_store_snap,
                                );
                                dem.data = d;
                                dem.beat_data = b;
                                dem.payload_cover = c;
                            }
                        } else if snoop_line != Some(la)
                            && !dem_write_conflict
                            && pool_maint_ready
                        {
                            pure::maint_q_remove(
                                &mut work_maint_q[pool_mb],
                                MAINT_POOL,
                                pi as u8,
                            );
                            // Payload registration reads the
                            // resident sectors; a granted write
                            // bank defers registration to the
                            // presentation lookup (spec 0.2).
                            let lk = self.lookup_line(
                                dem.paddr,
                                dem.size,
                                dem.use_bank_map,
                                &dem.bank_map,
                                refill_opt,
                                refill_suppress,
                                refill_victim_way,
                                intake_store_snap,
                                &mut ram_ledger,
                                &mut ram_perf,
                            );
                            let (d, b, c) = self.payload_from_lookup(
                                dem.paddr,
                                dem.size,
                                dem.use_bank_map,
                                &dem.bank_map,
                                &lk,
                            );
                            dem.data = d;
                            dem.beat_data = b;
                            dem.payload_cover = c;
                            dem.payload_hit = lk.hit;
                            dem.payload_staged = lk.staged_hit;
                            dem.payload_way_valid = lk.hit_way_valid;
                            dem.payload_way = lk.hit_way;
                            dem.payload_patch_gen = self.state_patch_gen;
                            dem.payload_valid = !self.payload_commit_touch(
                                la,
                                lk.hit,
                                lk.staged_hit,
                                lk.hit_way_valid,
                                lk.hit_way,
                                snoop_line,
                                &invals,
                                inval_count,
                                sbuf_drop_idx,
                                sbuf_drain,
                                refill_commit,
                            );
                            if dem.payload_valid
                                && lk.hit
                                && lk.hit_way_valid
                                && !lk.staged_hit
                            {
                                let set = pure::extract_index(dem.paddr, NUM_SETS);
                                let smask = pure::sector_mask(
                                    pure::byte_offset(dem.paddr),
                                    dem.size as usize,
                                    dem.use_bank_map,
                                    &dem.bank_map,
                                );
                                let mut sec = 0usize;
                                while sec < 4 {
                                    if smask.wrapping_shr(sec as u32) & 1 != 0 {
                                        let bank = pure::bank_id(
                                            set, lk.hit_way, sec, NUM_SETS, ASSOC,
                                        );
                                        if bank < 128 && write_bank_mask[bank] {
                                            dem.payload_valid = false;
                                        }
                                    }
                                    sec += 1;
                                }
                            }
                            if !dem.payload_valid {
                                pure::maint_q_push(
                                    &mut work_maint_q[pool_mb],
                                    MAINT_POOL,
                                    pi as u8,
                                );
                            }
                        } else if snoop_line != Some(la) && !dem_write_conflict {
                            pure::maint_q_push(
                                &mut work_maint_q[pool_mb],
                                MAINT_POOL,
                                pi as u8,
                            );
                            ram_perf.maint_deferrals =
                                ram_perf.maint_deferrals.wrapping_add(1);
                            if dem.bank_defer < L1D_MAX_DEFERRALS {
                                dem.bank_defer += 1;
                            }
                        }
                    }
                    work_paired_pool[pi] = dem;
                    continue;
                }
                if dem.state == DEMAND_RESULT {
                    if lane_presented[dem.lane] {
                        continue;
                    }
                    if paired_resp_count < paired_resp_budget && self.lsq_dcache_paired_load_resp.rdy() {
                        self.lsq_dcache_paired_load_resp.call(PairedLoadResp {
                            lane: dem.lane,
                            tid: dem.tid,
                            idx: dem.idx,
                            is_frag1: dem.is_frag1,
                            cflow_hint: dem.cflow_hint,
                            data: dem.data,
                            beat_data: dem.beat_data,
                            fault: dem.fault,
                            exok: dem.exok,
                            retry: false,
                        });
                        lane_presented[dem.lane] = true;
                        paired_resp_count += 1;
                        work_paired_pool[pi] = PAIRED_DEMAND_EMPTY;
                    }
                    continue;
                }
                // DEMAND_LOCAL due: hazards at result selection
                // still decide presentation (3.1/3.9/3.10); the
                // bytes come from the registered payload when
                // one is valid.
                let la = pure::line_addr_of(dem.paddr);
                let mut hazard = blocked_absorb_line == Some(la) || snoop_line == Some(la);
                let mut ii = 0usize;
                while ii < inval_count {
                    let iv = invals[ii];
                    if pure::line_addr_from(
                        self.maint_tag(iv.index, iv.way),
                        iv.index,
                        idx_bits,
                    ) == la
                    {
                        hazard = true;
                    }
                    ii += 1;
                }
                if let Some(st) = work_store {
                    if (st.cbo_type == CBO_INVAL || st.cbo_type == CBO_FLUSH)
                        && pure::line_addr_of(st.phys_addr) == la
                    {
                        hazard = true;
                    }
                }
                if let Some(cmd) = work_ctrl {
                    if (cmd.op == CBO_INVAL || cmd.op == CBO_FLUSH)
                        && pure::line_addr_of(cmd.line_addr) == la
                    {
                        hazard = true;
                    }
                }
                if hazard {
                    dem.fast = false;
                    dem.payload_valid = false;
                    if dem.bank_defer < L1D_MAX_DEFERRALS {
                        dem.bank_defer += 1;
                    }
                    work_paired_pool[pi] = dem;
                    continue;
                }
                // Resolve the presentation bytes and lookup
                // outcome: registered payload plus this cycle's
                // rank-1 store (and a same-line staged refill
                // under the overlay cover), or the full lookup.
                let mut hit = false;
                let mut staged_hit = false;
                let mut hit_way_valid = false;
                let mut hit_way = 0usize;
                let mut cover_complete = false;
                let mut data = 0u64;
                let mut beat = DCACHE_BEAT_ZERO;
                let mut cover = 0u16;
                if dem.payload_valid && dem.payload_patch_gen == self.state_patch_gen {
                    hit = dem.payload_hit;
                    staged_hit = dem.payload_staged;
                    hit_way_valid = dem.payload_way_valid;
                    hit_way = dem.payload_way;
                    data = dem.data;
                    beat = dem.beat_data;
                    cover = dem.payload_cover;
                    if let Some(rf) = refill_opt {
                        if !refill_suppress && pure::line_addr_of(rf.line_addr) == la {
                            // Staged fill takes precedence over
                            // the registered base; overlay
                            // bytes keep precedence over it.
                            let (d, b) = pure::refill_selected(
                                data,
                                beat,
                                cover,
                                dem.paddr,
                                dem.size,
                                dem.use_bank_map,
                                &dem.bank_map,
                                &rf.line_data,
                            );
                            data = d;
                            beat = b;
                            hit = true;
                            staged_hit = true;
                            hit_way_valid = true;
                            hit_way = refill_victim_way;
                        }
                    }
                    let (d, b, c) = pure::merge_store_selected(
                        data,
                        beat,
                        cover,
                        dem.paddr,
                        dem.size,
                        dem.use_bank_map,
                        &dem.bank_map,
                        intake_store_snap,
                    );
                    data = d;
                    beat = b;
                    cover = c;
                    cover_complete = pure::cover_complete(
                        dem.size,
                        dem.use_bank_map,
                        &dem.bank_map,
                        cover,
                    );
                } else {
                    // Maintenance port (3.8/4.3): a non-fast
                    // presentation lookup queues like any
                    // physical lookup and defers whole on a
                    // loss (status already issued; only the
                    // echo moves). A fast entry reserved its
                    // bank against every maintenance user at
                    // cycle start and presents on schedule; a
                    // staged hit reads no tag RAM.
                    let pool_mb = pure::tag_bank(pure::extract_index(dem.paddr, NUM_SETS));
                    let pool_staged = match refill_opt {
                        Some(rf) => {
                            !refill_suppress && pure::line_addr_of(rf.line_addr) == la
                        }
                        None => false,
                    };
                    if !pool_staged
                        && ((dem.fast && maint_pub_write.is_some() && maint_pub_resv[pool_mb])
                            || (!dem.fast
                                && (fast_pool_maint_resv[pool_mb]
                                    || !pure::maint_gate(
                                &work_maint_q[pool_mb],
                                MAINT_POOL,
                                pi as u8,
                                dem.bank_defer >= L1D_MAX_DEFERRALS,
                                false,
                                true,
                                ram_ledger.tag_maint[pool_mb] || maint_pub_resv[pool_mb],
                                ))))
                    {
                        pure::maint_q_push(
                            &mut work_maint_q[pool_mb],
                            MAINT_POOL,
                            pi as u8,
                        );
                        ram_perf.maint_deferrals =
                            ram_perf.maint_deferrals.wrapping_add(1);
                        if dem.bank_defer < L1D_MAX_DEFERRALS {
                            dem.bank_defer += 1;
                        }
                        work_paired_pool[pi] = dem;
                        continue;
                    }
                    pure::maint_q_remove(
                        &mut work_maint_q[pool_mb],
                        MAINT_POOL,
                        pi as u8,
                    );
                    let lk = self.lookup_line(
                        dem.paddr,
                        dem.size,
                        dem.use_bank_map,
                        &dem.bank_map,
                        refill_opt,
                        refill_suppress,
                        refill_victim_way,
                        intake_store_snap,
                        &mut ram_ledger,
                        &mut ram_perf,
                    );
                    hit = lk.hit;
                    staged_hit = lk.staged_hit;
                    hit_way_valid = lk.hit_way_valid;
                    hit_way = lk.hit_way;
                    cover_complete = lk.sbuf_cover;
                    let (d, b, c) = self.payload_from_lookup(
                        dem.paddr,
                        dem.size,
                        dem.use_bank_map,
                        &dem.bank_map,
                        &lk,
                    );
                    data = d;
                    beat = b;
                    cover = c;
                }
                if hit || cover_complete {
                    // Bank grant for a resident read; Sbuffer-only
                    // cover reads no data RAM. A fast entry holds
                    // its grant from C2 arbitration. The claim
                    // is taken in the presentation cycle exactly
                    // as before, payload or not, so same-bank
                    // deferral timing is unchanged.
                    let mut bank_ok = true;
                    if hit && hit_way_valid && !staged_hit {
                        let set = pure::extract_index(dem.paddr, NUM_SETS);
                        let smask = pure::sector_mask(
                            pure::byte_offset(dem.paddr),
                            dem.size as usize,
                            dem.use_bank_map,
                            &dem.bank_map,
                        );
                        let payload_registered = dem.payload_valid
                            && dem.payload_patch_gen == self.state_patch_gen;
                        let mut sec = 0usize;
                        while sec < 4 {
                            if smask.wrapping_shr(sec as u32) & 1 != 0 {
                                let bank = pure::bank_id(set, hit_way, sec, NUM_SETS, ASSOC);
                                if bank < 128
                                    && (claimed_mask[bank]
                                        || (!payload_registered && write_bank_mask[bank]))
                                {
                                    bank_ok = false;
                                }
                            }
                            sec += 1;
                        }
                        if bank_ok {
                            let mut sec2 = 0usize;
                            while sec2 < 4 {
                                if smask.wrapping_shr(sec2 as u32) & 1 != 0 {
                                    let bank =
                                        pure::bank_id(set, hit_way, sec2, NUM_SETS, ASSOC);
                                    if bank < 128 {
                                        claimed_mask[bank] = true;
                                    }
                                    // Only requested sectors activate.
                                    // A registered payload already
                                    // activated its sectors in the
                                    // registration cycle; its
                                    // presentation claim above only
                                    // preserves same-bank deferral
                                    // timing against younger pool
                                    // reads, with no second RAM read.
                                    if !payload_registered {
                                        ram_perf.data_sector_reads =
                                            ram_perf.data_sector_reads.wrapping_add(1);
                                        if !pure::claim_data_read(
                                            &mut ram_ledger, bank, la, sec2,
                                        ) {
                                            ram_perf.ram_port_conflicts = ram_perf
                                                .ram_port_conflicts
                                                .wrapping_add(1);
                                        }
                                    }
                                }
                                sec2 += 1;
                            }
                        } else {
                            ram_perf.data_bank_deferrals =
                                ram_perf.data_bank_deferrals.wrapping_add(1);
                        }
                    }
                    if !bank_ok || lane_presented[dem.lane] {
                        // Retain the resolved payload for the
                        // next cycle unless this cycle's
                        // commits can change it. The loss
                        // counts toward promotion (spec 3.8).
                        pure::maint_q_push(
                            &mut work_maint_q[pure::tag_bank(pure::extract_index(
                                dem.paddr, NUM_SETS,
                            ))],
                            MAINT_POOL,
                            pi as u8,
                        );
                        dem.fast = false;
                        if dem.bank_defer < L1D_MAX_DEFERRALS {
                            dem.bank_defer += 1;
                        }
                        dem.data = data;
                        dem.beat_data = beat;
                        dem.payload_cover = cover;
                        dem.payload_hit = hit;
                        dem.payload_staged = staged_hit;
                        dem.payload_way_valid = hit_way_valid;
                        dem.payload_way = hit_way;
                        dem.payload_patch_gen = self.state_patch_gen;
                        dem.payload_valid = !self.payload_commit_touch(
                            la,
                            hit,
                            staged_hit,
                            hit_way_valid,
                            hit_way,
                            snoop_line,
                            &invals,
                            inval_count,
                            sbuf_drop_idx,
                            sbuf_drain,
                            refill_commit,
                        );
                        work_paired_pool[pi] = dem;
                        continue;
                    }
                    if paired_resp_count < paired_resp_budget && self.lsq_dcache_paired_load_resp.rdy() {
                        self.lsq_dcache_paired_load_resp.call(PairedLoadResp {
                            lane: dem.lane,
                            tid: dem.tid,
                            idx: dem.idx,
                            is_frag1: dem.is_frag1,
                            cflow_hint: dem.cflow_hint,
                            data,
                            beat_data: beat,
                            fault: 0,
                            exok: false,
                            retry: false,
                        });
                        lane_presented[dem.lane] = true;
                        paired_resp_count += 1;
                        work_paired_pool[pi] = PAIRED_DEMAND_EMPTY;
                    } else {
                        // Blocked output retains its payload (3.8):
                        // snapshot into a result entry.
                        dem.state = DEMAND_RESULT;
                        dem.data = data;
                        dem.beat_data = beat;
                        dem.fault = 0;
                        dem.exok = false;
                        dem.fast = false;
                        dem.payload_valid = false;
                        work_paired_pool[pi] = dem;
                    }
                } else if pl2_load_budget > 0 && self.l1d_pl2_load_req.rdy() {
                    // Local retry found a miss: one PL2 demand with
                    // refill wanted (3.1). A fast promise revoked
                    // by a late invalidation lands here (1.3).
                    self.l1d_pl2_load_req.call(L1DPL2LoadReq { space: pure::key_space(dem.paddr), tid: dem.tid, order: dem.order,
                        phys_addr: pure::key_pa(dem.paddr),
                        size: dem.size,
                        idx: dem.idx,
                        is_frag1: dem.is_frag1,
                        memory_type: MEM_TYPE_CACHEABLE,
                        want_refill: true,
                        cflow_hint: dem.cflow_hint,
                        bank_map: dem.bank_map,
                        use_bank_map: dem.use_bank_map,
                        excl: false,
                    });
                    pl2_load_budget -= 1;
                    dem.state = DEMAND_WAIT_PL2;
                    dem.fast = false;
                    dem.payload_valid = false;
                    let (rd, rb, rsc, rbc, rttl) = self.relay_capture_snap(
                        dem.paddr,
                        dem.size,
                        dem.use_bank_map,
                        &dem.bank_map,
                        intake_store_snap,
                    );
                    dem.data = rd;
                    dem.beat_data = rb;
                    dem.relay_scalar_cover = rsc;
                    dem.payload_cover = rbc;
                    dem.relay_ttl = rttl;
                    dem.payload_patch_gen = self.state_patch_gen;
                    dem.relay_valid = true;
                    work_paired_pool[pi] = dem;
                } else {
                    dem.state = DEMAND_NEED_PL2;
                    dem.fast = false;
                    dem.payload_valid = false;
                    work_paired_pool[pi] = dem;
                }
            }

            // P.2 C3 status slots and pool transfer. The status
            // is unconditional (1.3): a bound sink must accept it;
            // bubbles are absent calls in this encoding.
            let mut lane = 0usize;
            while lane < N_RD {
                let mut slot = work_paired_pipe[lane][2];
                if slot.valid {
                    if slot.outcome == PAIRED_DEMAND && slot.hit {
                        let la = pure::line_addr_of(slot.paddr);
                        let mut hazard = snoop_line == Some(la);
                        let mut ii = 0usize;
                        while ii < inval_count {
                            let iv = invals[ii];
                            if pure::line_addr_from(
                                self.maint_tag(iv.index, iv.way),
                                iv.index,
                                idx_bits,
                            ) == la
                            {
                                hazard = true;
                            }
                            ii += 1;
                        }
                        if let Some(st) = work_store {
                            if (st.cbo_type == CBO_INVAL || st.cbo_type == CBO_FLUSH)
                                && pure::line_addr_of(st.phys_addr) == la
                            {
                                hazard = true;
                            }
                        }
                        if let Some(cmd) = work_ctrl {
                            if (cmd.op == CBO_INVAL || cmd.op == CBO_FLUSH)
                                && pure::line_addr_of(cmd.line_addr) == la
                            {
                                hazard = true;
                            }
                        }
                        if let Some(rf) = refill_opt {
                            if !refill_suppress
                                && pure::line_addr_of(rf.line_addr) != la
                                && pure::extract_index(rf.line_addr, NUM_SETS)
                                    == pure::extract_index(slot.paddr, NUM_SETS)
                                && slot.hit_way_valid
                                && refill_victim_way == slot.hit_way
                            {
                                hazard = true;
                            }
                        }
                        if hazard {
                            slot.hit = false;
                            slot.data_on_time = false;
                            slot.hazard_retry = true;
                            slot.miss = false;
                        }
                    }
                    if slot.data_on_time {
                        // A fill write naming the fast bank
                        // revokes the grant before the status
                        // slot issues (spec 0.2/3.8): the
                        // reservation scan withheld the read
                        // grant, payload registration below
                        // skips the write bank, and the demand
                        // pools as a recovery entry. A drain
                        // merge never names a reserved fast
                        // bank (it defers in Phase B2), and a
                        // drain write on an unreserved fast
                        // bank only skips payload registration;
                        // the presentation lookup then keeps
                        // the fast slot.
                        if slot.hit_way_valid {
                            let set = pure::extract_index(slot.paddr, NUM_SETS);
                            let smask = pure::sector_mask(
                                pure::byte_offset(slot.paddr),
                                slot.size as usize,
                                slot.use_bank_map,
                                &slot.bank_map,
                            );
                            let mut sec = 0usize;
                            while sec < 4 {
                                if smask.wrapping_shr(sec as u32) & 1 != 0 {
                                    let bank = pure::bank_id(
                                        set, slot.hit_way, sec, NUM_SETS, ASSOC,
                                    );
                                    if bank < 128 && refill_write_mask[bank] {
                                        slot.data_on_time = false;
                                    }
                                }
                                sec += 1;
                            }
                        }
                        // A result already occupying the return lane
                        // at C4 revokes the fast reservation (3.8).
                        let mut i = 0usize;
                        while i < RESP_DEPTH {
                            let e = work_paired_pool[i];
                            if e.valid
                                && e.lane == lane
                                && ((e.state == DEMAND_RESULT && e.due_in <= 2)
                                    || (e.state == DEMAND_LOCAL && e.due_in <= 1))
                            {
                                slot.data_on_time = false;
                            }
                            i += 1;
                        }
                    }
                    // PL2 spec 3.1: resolve every captured offer
                    // at the C3 fixed slot. Keep only a live
                    // uncovered miss; a local hit, complete
                    // Sbuffer coverage or a hazard retry cancels.
                    // The capture cannot delay this status.
                    if slot.spec_captured {
                        let keep = slot.outcome == PAIRED_DEMAND
                            && slot.miss
                            && !slot.hazard_retry;
                        self.pl2_resolve.call(Pl2Resolve {
                            space: pure::key_space(slot.paddr),
                            lane,
                            generation: slot.spec_generation,
                            keep,
                            tid: slot.tid,
                            order: slot.order,
                            phys_addr: pure::key_pa(slot.paddr),
                            size: slot.size,
                            idx: slot.idx,
                            is_frag1: slot.is_frag1,
                            cflow_hint: slot.cflow_hint,
                            bank_map: slot.bank_map,
                            use_bank_map: slot.use_bank_map,
                            want_refill: true,
                        });
                    }
                    self.lsq_dcache_paired_status.call(PairedLoadStatus {
                        valid: true,
                        lane,
                        tid: slot.tid,
                        idx: slot.idx,
                        is_frag1: slot.is_frag1,
                        cflow_hint: slot.cflow_hint,
                        hit: slot.outcome == PAIRED_DEMAND && slot.hit,
                        data_on_time: slot.data_on_time,
                    });
                    if slot.outcome == PAIRED_DEMAND && !slot.pooled {
                        let mut free_at: Option<usize> = None;
                        let mut i = 0usize;
                        while i < RESP_DEPTH {
                            if !work_paired_pool[i].valid {
                                free_at = Some(i);
                                break;
                            }
                            i += 1;
                        }
                        let at = free_at
                            .expect("L1DCacheCL: paired pool allocation without reservation");
                        // Register the selected-byte payload at
                        // C3 for a local demand from the front
                        // stage result (spec 4.2): the C1
                        // tag-match/CAM branches and the C2
                        // reduction already resolved hit, way and
                        // overlay cover, so C3 reads only the
                        // selected resident bytes at the reduced
                        // way instead of repeating the tag compare
                        // and Sbuffer CAM. The C4 fast presentation
                        // (or the C5 recovery presentation, after
                        // one maintenance cycle) then merges only
                        // the rank-1 store of its own cycle.
                        // Registration requires the common form:
                        // a hit whose selected bytes carry no
                        // Sbuffer overlay cover (the front stage
                        // registers the fresh mask, not the fresh
                        // bytes), no C2 touch of the line, the
                        // reduced way still holding the line, and
                        // no C3 commit or absorb intake touching
                        // it. Every other local form (overlay
                        // cover, cover-only, staged fill not yet
                        // resident, touched line) registers no
                        // payload here and the pool lookup decides
                        // exactly as an unregistered demand, in
                        // the due-count maintenance cycle or the
                        // presentation cycle. Hazard-retry and
                        // miss demands likewise register none.
                        let mut payload_valid = false;
                        let mut payload_hit = false;
                        let mut payload_staged = false;
                        let mut payload_way_valid = false;
                        let mut payload_way = 0usize;
                        let payload_cover = 0u16;
                        let mut payload_data = 0u64;
                        let mut payload_beat = DCACHE_BEAT_ZERO;
                        if slot.hit
                            && slot.hit_way_valid
                            && !slot.hazard_retry
                            && !slot.payload_poison
                            && pure::selected_cover(
                                slot.paddr,
                                slot.size,
                                slot.use_bank_map,
                                &slot.bank_map,
                                slot.sbuf_fresh_mask,
                            ) == 0
                        {
                            let la = pure::line_addr_of(slot.paddr);
                            let set = pure::extract_index(slot.paddr, NUM_SETS);
                            let tg = pure::extract_tag(slot.paddr, idx_bits);
                            let way = slot.hit_way;
                            let intake_touch = match intake_store_snap {
                                Some(st) => {
                                    pure::is_absorbable(&st)
                                        && pure::line_addr_of(st.phys_addr) == la
                                }
                                None => false,
                            };
                            // Payload registration reads the
                            // resident sectors this cycle; a
                            // granted write bank defers
                            // registration to the pool lookup
                            // (spec 0.2). A fast slot whose bank
                            // a drain merge writes keeps its
                            // status promise through the
                            // presentation lookup instead.
                            let mut payload_write_conflict = false;
                            {
                                let smask = pure::sector_mask(
                                    pure::byte_offset(slot.paddr),
                                    slot.size as usize,
                                    slot.use_bank_map,
                                    &slot.bank_map,
                                );
                                let mut sec = 0usize;
                                while sec < 4 {
                                    if smask.wrapping_shr(sec as u32) & 1 != 0 {
                                        let bank =
                                            pure::bank_id(set, way, sec, NUM_SETS, ASSOC);
                                        if bank < 128 && write_bank_mask[bank] {
                                            payload_write_conflict = true;
                                        }
                                    }
                                    sec += 1;
                                }
                            }
                            if way < ASSOC
                                && self.state_tag_valid[set][way]
                                && self.lane_tag(lane, set, way) == tg
                                && !intake_touch
                                && !payload_write_conflict
                                && !self.payload_commit_touch(
                                    la,
                                    true,
                                    slot.staged_hit,
                                    true,
                                    way,
                                    snoop_line,
                                    &invals,
                                    inval_count,
                                    sbuf_drop_idx,
                                    sbuf_drain,
                                    refill_commit,
                                )
                            {
                                // Registered payload read activates
                                // only the requested sectors.
                                {
                                    let smask = pure::sector_mask(
                                        pure::byte_offset(slot.paddr),
                                        slot.size as usize,
                                        slot.use_bank_map,
                                        &slot.bank_map,
                                    );
                                    let mut sec = 0usize;
                                    while sec < 4 {
                                        if smask.wrapping_shr(sec as u32) & 1 != 0 {
                                            ram_perf.data_sector_reads = ram_perf
                                                .data_sector_reads
                                                .wrapping_add(1);
                                            let bank = pure::bank_id(
                                                set, way, sec, NUM_SETS, ASSOC,
                                            );
                                            if !pure::claim_data_read(&mut ram_ledger, 
                                                bank,
                                                pure::line_addr_of(slot.paddr),
                                                sec,
                                            ) {
                                                ram_perf.ram_port_conflicts = ram_perf
                                                    .ram_port_conflicts
                                                    .wrapping_add(1);
                                            }
                                        }
                                        sec += 1;
                                    }
                                }
                                let base = self.data_line(set, way);
                                payload_data = pure::extract_bytes(
                                    &base,
                                    pure::byte_offset(slot.paddr),
                                    slot.size as usize,
                                );
                                payload_beat = if slot.use_bank_map {
                                    pure::extract_beat_bytes(&base, &slot.bank_map)
                                } else {
                                    DCACHE_BEAT_ZERO
                                };
                                payload_hit = true;
                                payload_staged = slot.staged_hit;
                                payload_way_valid = true;
                                payload_way = way;
                                payload_valid = true;
                            }
                        }
                        // A spec-captured keep enters WAIT_PL2
                        // here: capture its relay snapshot from
                        // this cycle's fresh view (maintenance
                        // ages it across the edge).
                        let relay_wait = slot.miss && !slot.hazard_retry && slot.spec_captured;
                        let (relay_data, relay_beat, relay_sc, relay_bc, relay_ttl) =
                            if relay_wait {
                                self.relay_capture_snap(
                                    slot.paddr,
                                    slot.size,
                                    slot.use_bank_map,
                                    &slot.bank_map,
                                    intake_store_snap,
                                )
                            } else {
                                (payload_data, payload_beat, 0, payload_cover, 0)
                            };
                        work_paired_pool[at] = PairedDemand {
                            valid: true,
                            state: if slot.miss && !slot.hazard_retry {
                                if slot.spec_captured {
                                    // The C3 keep is the demand;
                                    // no ordinary request follows.
                                    DEMAND_WAIT_PL2
                                } else {
                                    DEMAND_NEED_PL2
                                }
                            } else {
                                DEMAND_LOCAL
                            },
                            lane,
                            tid: slot.tid,
                            order: slot.order,
                            idx: slot.idx,
                            is_frag1: slot.is_frag1,
                            cflow_hint: slot.cflow_hint,
                            paddr: slot.paddr,
                            size: slot.size,
                            use_bank_map: slot.use_bank_map,
                            bank_map: slot.bank_map,
                            due_in: if slot.data_on_time { 1 } else { 2 },
                            fast: slot.data_on_time,
                            hit_way_valid: slot.hit_way_valid,
                            hit_way: slot.hit_way,
                            age: work_paired_stamp,
                            rank: 0,
                            bank_defer: 0,
                            payload_valid,
                            payload_hit,
                            payload_staged,
                            payload_way_valid,
                            payload_way,
                            payload_cover: relay_bc,
                            payload_patch_gen: self.state_patch_gen,
                            relay_valid: relay_wait,
                            relay_scalar_cover: relay_sc,
                            relay_ttl,
                            data: relay_data,
                            beat_data: relay_beat,
                            fault: 0,
                            exok: false,
                        };
                        work_paired_stamp = work_paired_stamp.wrapping_add(1);
                    }
                }
                lane += 1;
            }

            // P.3 C2 arbitration: hazard recheck, PL2 issue for a
            // miss before the status (3.3), PLRU touch and
            // predictor training on a verified hit (2.2/2.9), and
            // the fast-return bank grant in ascending lane order.
            let mut fast_claimed = [0usize; N_RD];
            let mut fast_claimed_count = 0usize;
            let mut lane = 0usize;
            while lane < N_RD {
                let mut slot = work_paired_pipe[lane][1];
                if slot.valid && slot.outcome == PAIRED_DEMAND {
                    // C2 reduce (spec 4.2): merge the C1-registered
                    // tag-match and Sbuffer CAM branch results.
                    // A staged fill wins over a resident way; the
                    // C0-edge fill is resident-form at its victim
                    // way, ordered with snapshot matches by way.
                    if slot.staged_match {
                        slot.hit = true;
                        slot.hit_way_valid = true;
                        slot.hit_way = slot.staged_way;
                        slot.staged_hit = true;
                    } else {
                        let mut best: Option<usize> = None;
                        let mut w = 0usize;
                        while w < ASSOC {
                            if (slot.tag_match.wrapping_shr(w as u32) & 1) != 0 {
                                best = Some(w);
                                break;
                            }
                            w += 1;
                        }
                        if slot.c0_fill_match {
                            best = Some(match best {
                                Some(b) => b.min(slot.c0_fill_way),
                                None => slot.c0_fill_way,
                            });
                        }
                        slot.hit = best.is_some();
                        slot.hit_way_valid = best.is_some();
                        slot.hit_way = best.unwrap_or(0);
                        slot.staged_hit = false;
                    }
                    slot.sbuf_cover = slot.span_mask != 0
                        && (slot.sbuf_fresh_mask & slot.span_mask) == slot.span_mask;
                    slot.hazard_retry =
                        slot.hazard_c1 && (slot.hit || slot.hazard_snoop_c1);
                    if slot.hazard_retry {
                        slot.hit = false;
                    }
                    slot.miss = !slot.hit && !slot.sbuf_cover && !slot.hazard_retry;
                    let la = pure::line_addr_of(slot.paddr);
                    // C2 touch record for the C3 payload stage:
                    // any commit this cycle that can change the
                    // line behind the C1-registered tag/CAM
                    // results poisons the slot-fed payload; the
                    // pool lookup then decides exactly as before.
                    {
                        let mut poison = snoop_line == Some(la);
                        let mut ii = 0usize;
                        while ii < inval_count {
                            let iv = invals[ii];
                            if pure::line_addr_from(
                                self.maint_tag(iv.index, iv.way),
                                iv.index,
                                idx_bits,
                            ) == la
                            {
                                poison = true;
                            }
                            ii += 1;
                        }
                        if let Some(st) = intake_store_snap {
                            if pure::is_absorbable(&st)
                                && pure::line_addr_of(st.phys_addr) == la
                            {
                                poison = true;
                            }
                        }
                        if let Some(rf) = refill_opt {
                            if pure::line_addr_of(rf.line_addr) == la {
                                poison = true;
                            }
                        }
                        if let Some(dr) = sbuf_drain {
                            if self.state_sbuf[dr.entry_idx].line_addr == la {
                                poison = true;
                            }
                        }
                        let mut di = 0usize;
                        while di < 2 {
                            if let Some(drop_i) = sbuf_drop_idx[di] {
                                if self.state_sbuf[drop_i].line_addr == la {
                                    poison = true;
                                }
                            }
                            di += 1;
                        }
                        slot.payload_poison = poison;
                    }
                    let mut hazard = snoop_line == Some(la);
                    let mut ii = 0usize;
                    while ii < inval_count {
                        let iv = invals[ii];
                        if pure::line_addr_from(
                            self.maint_tag(iv.index, iv.way),
                            iv.index,
                            idx_bits,
                        ) == la
                        {
                            hazard = true;
                        }
                        ii += 1;
                    }
                    if let Some(st) = work_store {
                        if (st.cbo_type == CBO_INVAL || st.cbo_type == CBO_FLUSH)
                            && pure::line_addr_of(st.phys_addr) == la
                        {
                            hazard = true;
                        }
                    }
                    if let Some(cmd) = work_ctrl {
                        if (cmd.op == CBO_INVAL || cmd.op == CBO_FLUSH)
                            && pure::line_addr_of(cmd.line_addr) == la
                        {
                            hazard = true;
                        }
                    }
                    if let Some(rf) = refill_opt {
                        if !refill_suppress
                            && pure::line_addr_of(rf.line_addr) != la
                            && pure::extract_index(rf.line_addr, NUM_SETS)
                                == pure::extract_index(slot.paddr, NUM_SETS)
                            && slot.hit_way_valid
                            && refill_victim_way == slot.hit_way
                        {
                            hazard = true;
                        }
                    }
                    if hazard && (slot.hit || snoop_line == Some(la)) {
                        slot.hit = false;
                        slot.hazard_retry = true;
                        slot.miss = false;
                    }
                    if slot.miss && !slot.hazard_retry && !slot.pooled && !slot.spec_captured {
                        if pl2_load_budget > 0 && self.l1d_pl2_load_req.rdy() {
                            self.l1d_pl2_load_req.call(L1DPL2LoadReq { space: pure::key_space(slot.paddr), tid: slot.tid, order: slot.order,
                                phys_addr: pure::key_pa(slot.paddr),
                                size: slot.size,
                                idx: slot.idx,
                                is_frag1: slot.is_frag1,
                                memory_type: MEM_TYPE_CACHEABLE,
                                want_refill: true,
                                cflow_hint: slot.cflow_hint,
                                bank_map: slot.bank_map,
                                use_bank_map: slot.use_bank_map,
                                excl: false,
                            });
                            pl2_load_budget -= 1;
                            let mut free_at: Option<usize> = None;
                            let mut i = 0usize;
                            while i < RESP_DEPTH {
                                if !work_paired_pool[i].valid {
                                    free_at = Some(i);
                                    break;
                                }
                                i += 1;
                            }
                            let at = free_at
                                .expect("L1DCacheCL: paired pool allocation without reservation");
                            let (relay_data, relay_beat, relay_sc, relay_bc, relay_ttl) = self
                                .relay_capture_snap(
                                    slot.paddr,
                                    slot.size,
                                    slot.use_bank_map,
                                    &slot.bank_map,
                                    intake_store_snap,
                                );
                            work_paired_pool[at] = PairedDemand {
                                valid: true,
                                state: DEMAND_WAIT_PL2,
                                lane,
                                tid: slot.tid,
                                order: slot.order,
                                idx: slot.idx,
                                is_frag1: slot.is_frag1,
                                cflow_hint: slot.cflow_hint,
                                paddr: slot.paddr,
                                size: slot.size,
                                use_bank_map: slot.use_bank_map,
                                bank_map: slot.bank_map,
                                due_in: 0,
                                fast: false,
                                hit_way_valid: false,
                                hit_way: 0,
                                age: work_paired_stamp,
                                rank: 0,
                                bank_defer: 0,
                                payload_valid: false,
                                payload_hit: false,
                                payload_staged: false,
                                payload_way_valid: false,
                                payload_way: 0,
                                payload_cover: relay_bc,
                                payload_patch_gen: self.state_patch_gen,
                                relay_valid: true,
                                relay_scalar_cover: relay_sc,
                                relay_ttl,
                                data: relay_data,
                                beat_data: relay_beat,
                                fault: 0,
                                exok: false,
                            };
                            work_paired_stamp = work_paired_stamp.wrapping_add(1);
                            slot.pooled = true;
                            slot.reserved = false;
                        }
                    }
                    if slot.hit && !slot.hazard_retry {
                        let set = pure::extract_index(slot.paddr, NUM_SETS);
                        if slot.hit_way_valid && !slot.staged_hit {
                            if touch_count < L1D_TOUCH_CAP {
                                touches[touch_count] = TouchOp {
                                    index: set,
                                    way: slot.hit_way,
                                };
                                touch_count += 1;
                            }
                            if train_count < N_RD {
                                trains[train_count] = TrainOp {
                                    index: set,
                                    way: slot.hit_way,
                                    tag: pure::extract_tag(slot.paddr, idx_bits),
                                    fingerprint: pure::microtag_fingerprint(slot.vaddr),
                                };
                                train_count += 1;
                            }
                        }
                        // Fast case (4.2): single sector, correct
                        // prediction, verified resident hit, bank
                        // grant, free return lane, no blocked older
                        // store on the line.
                        let smask = pure::sector_mask(
                            pure::byte_offset(slot.paddr),
                            slot.size as usize,
                            slot.use_bank_map,
                            &slot.bank_map,
                        );
                        let single_sector = smask != 0 && (smask & (smask - 1)) == 0;
                        let mut lane_blocked = blocked_absorb_line == Some(la);
                        let mut i = 0usize;
                        while i < RESP_DEPTH {
                            let e = work_paired_pool[i];
                            if e.valid
                                && e.lane == lane
                                && (e.state == DEMAND_RESULT
                                    || (e.state == DEMAND_LOCAL && e.due_in <= 1))
                            {
                                lane_blocked = true;
                            }
                            i += 1;
                        }
                        if single_sector
                            && slot.pred_valid
                            && slot.hit_way_valid
                            && slot.pred_way == slot.hit_way
                            && !slot.staged_hit
                            && !lane_blocked
                        {
                            let sector = smask.trailing_zeros() as usize;
                            let bank = pure::bank_id(set, slot.hit_way, sector, NUM_SETS, ASSOC);
                            let mut conflict = false;
                            // A promoted drain merge or promoted
                            // pending fill reserves its banks
                            // against younger fast grants
                            // (spec 3.8), bounding its bank
                            // deferral to reservations already
                            // promised.
                            if bank < 128
                                && (promoted_drain_mask[bank]
                                    || (fill_promoted && fill_deferred_mask[bank]))
                            {
                                conflict = true;
                            }
                            let mut ci = 0usize;
                            while ci < fast_claimed_count {
                                if fast_claimed[ci] == bank {
                                    conflict = true;
                                }
                                ci += 1;
                            }
                            let mut ci = 0usize;
                            while ci < indep_deferred_count {
                                if indep_deferred_banks[ci] == bank {
                                    conflict = true;
                                }
                                ci += 1;
                            }
                            let mut pi2 = 0usize;
                            while pi2 < RESP_DEPTH {
                                let e = self.state_paired_pool[pi2];
                                if e.valid
                                    && e.state == DEMAND_LOCAL
                                    && e.due_in == 2
                                    && e.hit_way_valid
                                {
                                    let eset = pure::extract_index(e.paddr, NUM_SETS);
                                    let esmask = pure::sector_mask(
                                        pure::byte_offset(e.paddr),
                                        e.size as usize,
                                        e.use_bank_map,
                                        &e.bank_map,
                                    );
                                    let mut sec = 0usize;
                                    while sec < 4 {
                                        if esmask.wrapping_shr(sec as u32) & 1 != 0
                                            && pure::bank_id(eset, e.hit_way, sec, NUM_SETS, ASSOC)
                                                == bank
                                        {
                                            conflict = true;
                                        }
                                        sec += 1;
                                    }
                                }
                                pi2 += 1;
                            }
                            if !conflict {
                                fast_claimed[fast_claimed_count] = bank;
                                fast_claimed_count += 1;
                                slot.data_on_time = true;
                            } else {
                                ram_perf.data_bank_deferrals =
                                    ram_perf.data_bank_deferrals.wrapping_add(1);
                            }
                        }
                    }
                    work_paired_pipe[lane][1] = slot;
                }
                lane += 1;
            }

            // P.4 C1 continuation: consume the reserved slot. An
            // absent, annulled, faulted or key-mismatched
            // continuation cancels the prologue; the status slot
            // still fires at C3 and no demand echo arises (3.3).
            let mut conts: [Option<PairedLoadContinuation>; N_RD] = [None; N_RD];
            for cont in self.pending_paired_cont.drain() {
                if cont.lane < N_RD && conts[cont.lane].is_none() {
                    conts[cont.lane] = Some(cont);
                }
            }
            let mut lane = 0usize;
            while lane < N_RD {
                let mut slot = work_paired_pipe[lane][0];
                if slot.valid {
                    // Prediction reduce: the C0-registered match
                    // vector resolves here, one stage before the
                    // C2 bank arbitration consumes it (spec 4.2).
                    slot.pred_valid = slot.pred_match.count_ones() == 1
                        && !slot.pred_train_suppress
                        && (slot.pred_match & slot.c0_clear_mask) == 0;
                    slot.pred_way = if slot.pred_match.count_ones() == 1 {
                        slot.pred_match.trailing_zeros() as usize
                    } else {
                        0
                    };
                    let cont = conts[lane];
                    let live = match cont {
                        Some(c) => {
                            c.pa_valid
                                && c.tid == slot.tid
                                && c.cflow_hint == slot.cflow_hint
                                && (c.paddr & 0xFFF) == (slot.vaddr & 0xFFF)
                        }
                        None => false,
                    };
                    if !live {
                        slot.outcome = PAIRED_NO_DEMAND;
                        slot.reserved = false;
                    } else if let Some(c) = cont {
                        slot.paddr = c.paddr;
                        if c.memory_type != MEM_TYPE_CACHEABLE {
                            // NC/IO: no demand; the LSQ owns any
                            // later independent read (3.3).
                            slot.outcome = PAIRED_NO_DEMAND;
                            slot.reserved = false;
                        } else {
                            slot.outcome = PAIRED_DEMAND;
                            // C1 parallel branches (spec 4.2): the
                            // physical tag compare reads only the
                            // C0 tag-row snapshot, and the Sbuffer
                            // CAM registers its fresh byte mask.
                            // Neither branch reads data RAM or
                            // overlays payload bytes; hit, coverage
                            // and miss merge at C2.
                            let la = pure::line_addr_of(c.paddr);
                            let tg = pure::extract_tag(c.paddr, idx_bits);
                            let mut tag_match = 0u32;
                            let mut w = 0usize;
                            while w < ASSOC {
                                if (slot.tag_row_valid.wrapping_shr(w as u32) & 1) != 0
                                    && (slot.c0_clear_mask.wrapping_shr(w as u32) & 1) == 0
                                    && slot.tag_row_tag[w] == tg
                                {
                                    tag_match |= 1u32.wrapping_shl(w as u32);
                                }
                                w += 1;
                            }
                            slot.tag_match = tag_match;
                            slot.staged_match = match refill_opt {
                                Some(rf) => {
                                    !refill_suppress
                                        && pure::line_addr_of(rf.line_addr) == la
                                }
                                None => false,
                            };
                            slot.staged_way = refill_victim_way;
                            slot.c0_fill_match =
                                slot.c0_fill_valid && slot.c0_fill_line == la;
                            // Sbuffer CAM: first live entry for the
                            // line, plus a same-cycle absorb intake
                            // for the line (spec 3.9 rank-1 form).
                            let mut fresh_mask = 0u64;
                            let mut si = 0usize;
                            while si < NUM_SBUF {
                                let e = self.state_sbuf[si];
                                if e.valid && e.line_addr == la {
                                    fresh_mask = e.line_mask;
                                    break;
                                }
                                si += 1;
                            }
                            if let Some(st) = intake_store_snap {
                                if pure::is_absorbable(&st)
                                    && pure::line_addr_of(st.phys_addr) == la
                                {
                                    fresh_mask |= if st.use_bank_map
                                        && !pure::is_zero_block(&st)
                                    {
                                        pure::bank_map_mask(&st.bank_map)
                                    } else {
                                        let (off, sz, _sd) = pure::store_effect(&st);
                                        pure::span_mask(off, sz)
                                    };
                                }
                            }
                            slot.sbuf_fresh_mask = fresh_mask;
                            let mut hazard = snoop_line == Some(la);
                            let mut ii = 0usize;
                            while ii < inval_count {
                                let iv = invals[ii];
                                if pure::line_addr_from(
                                    self.maint_tag(iv.index, iv.way),
                                    iv.index,
                                    idx_bits,
                                ) == la
                                {
                                    hazard = true;
                                }
                                ii += 1;
                            }
                            if let Some(st) = work_store {
                                if (st.cbo_type == CBO_INVAL || st.cbo_type == CBO_FLUSH)
                                    && pure::line_addr_of(st.phys_addr) == la
                                {
                                    hazard = true;
                                }
                            }
                            if let Some(cmd) = work_ctrl {
                                if (cmd.op == CBO_INVAL || cmd.op == CBO_FLUSH)
                                    && pure::line_addr_of(cmd.line_addr) == la
                                {
                                    hazard = true;
                                }
                            }
                            slot.hazard_c1 = hazard;
                            slot.hazard_snoop_c1 = snoop_line == Some(la);
                            // PL2 spec 1.1/3.1: offer the eligible
                            // cacheable continuation to PL2 on the
                            // C1 edge, before the lookup outcome
                            // resolves at C3. A snoop-blocked line
                            // creates no offer. The hit result that
                            // would suppress the offer under an
                            // invalidation hazard is not reduced
                            // until C2, so that rare coincidence
                            // offers and resolves cancel at C3
                            // instead; no demand, status or data
                            // timing changes. Refusal cannot stall
                            // the PA read; the ordinary C2 demand
                            // then applies.
                            if !slot.hazard_snoop_c1 {
                                let generation = work_spec_gen[lane];
                                work_spec_gen[lane] = generation.wrapping_add(1);
                                slot.spec_generation = generation;
                                slot.spec_captured = match self.pl2_lookup.try_call(Pl2LookupOffer {
                                        space: pure::key_space(c.paddr),
                                        lane,
                                        generation,
                                        tid: slot.tid,
                                        order: slot.order,
                                        phys_addr: pure::key_pa(c.paddr),
                                        size: slot.size,
                                        idx: slot.idx,
                                        is_frag1: slot.is_frag1,
                                        cflow_hint: slot.cflow_hint,
                                        bank_map: slot.bank_map,
                                        use_bank_map: slot.use_bank_map,
                                        memory_type: c.memory_type,
                                        want_refill: true,
                                }) {
                                    Some(true) => true,
                                    _ => false,
                                };
                            }
                        }
                    }
                    work_paired_pipe[lane][0] = slot;
                }
                lane += 1;
            }

            // P.5 C0 prologue intake and lane shift. The
            // fingerprint match vector, tag row and conflict
            // masks register here; a unique valid match selects
            // the candidate at C1 and a predictor/tag write
            // conflict this cycle suppresses it there (2.9).
            let mut next_pipe = [[PAIRED_SLOT_EMPTY; L1D_PAIRED_STAGES]; N_RD];
            let mut lane = 0usize;
            while lane < N_RD {
                next_pipe[lane][1] = work_paired_pipe[lane][0];
                next_pipe[lane][2] = work_paired_pipe[lane][1];
                lane += 1;
            }
            let mut seen_lane = [false; N_RD];
            for pro in self.pending_paired_prologue.drain() {
                assert!(
                    pro.lane < N_RD,
                    "L1DCacheCL: paired prologue lane {} out of range",
                    pro.lane
                );
                assert!(
                    !seen_lane[pro.lane],
                    "L1DCacheCL: duplicate paired prologue on lane {} in one cycle",
                    pro.lane
                );
                seen_lane[pro.lane] = true;
                // Byte-selection form (spec 3.1): scalar size in
                // 1..=8 within the line, or a mapped selection
                // with at least one selected byte. Sender
                // obligation; a violation is a protocol error.
                assert!(
                    if pro.use_bank_map {
                        pure::bank_map_mask(&pro.bank_map) != 0
                    } else {
                        pro.size >= 1
                            && pro.size <= 8
                            && pure::byte_offset(pro.vaddr) + (pro.size as usize) <= CACHE_BLK_SIZE
                    },
                    "L1DCacheCL: paired prologue byte selection out of form"
                );
                // C0 front-end capture (spec 4.2): fingerprint
                // compare against this lane's microtag replica,
                // selected tag-row read, byte-selection span and
                // the same-edge clear/train conflict masks are
                // registered in the slot. Uniqueness, prediction
                // suppression and the physical compare resolve
                // in later stages, so no C0 result is consumed
                // combinationally by a later cloud this cycle.
                let set = pure::extract_index(pro.vaddr, NUM_SETS);
                // C0 reads this lane's tag replica bank and its
                // microtag replica (spec 2.1/2.9); one prologue
                // per lane per cycle is asserted above. A fill
                // publication on the same bank defers this
                // lane's replica write, so the read claim is
                // granted by construction (0.2).
                ram_perf.tag_lane_reads = ram_perf.tag_lane_reads.wrapping_add(1);
                if !pure::claim_tag_lane(&mut ram_ledger, pro.lane, set) {
                    ram_perf.ram_port_conflicts =
                        ram_perf.ram_port_conflicts.wrapping_add(1);
                }
                ram_perf.microtag_reads = ram_perf.microtag_reads.wrapping_add(1);
                if !pure::claim_microtag(&mut ram_ledger, pro.lane) {
                    ram_perf.ram_port_conflicts =
                        ram_perf.ram_port_conflicts.wrapping_add(1);
                }
                let fp = pure::microtag_fingerprint(pro.vaddr);
                let mut pred_match = 0u32;
                let mut tag_row_tag = [0u64; L1D_PAIRED_TAG_ROW_WAYS];
                let mut tag_row_valid = 0u32;
                let mut w = 0usize;
                while w < ASSOC {
                    if self.state_microtag_valid[set][w]
                        && self.state_microtag[pro.lane][set][w] == fp
                    {
                        pred_match |= 1u32.wrapping_shl(w as u32);
                    }
                    tag_row_tag[w] = self.lane_tag(pro.lane, set, w);
                    if self.state_tag_valid[set][w] {
                        tag_row_valid |= 1u32.wrapping_shl(w as u32);
                    }
                    w += 1;
                }
                let mut c0_clear_mask = 0u32;
                let mut ii = 0usize;
                while ii < inval_count {
                    if invals[ii].index == set {
                        c0_clear_mask |= 1u32.wrapping_shl(invals[ii].way as u32);
                    }
                    ii += 1;
                }
                let mut c0_fill_valid = false;
                let mut c0_fill_line = 0u64;
                if let Some(rf) = refill_opt {
                    if !refill_suppress {
                        c0_fill_valid = true;
                        c0_fill_line = pure::line_addr_of(rf.line_addr);
                        if pure::extract_index(rf.line_addr, NUM_SETS) == set {
                            c0_clear_mask |=
                                1u32.wrapping_shl(refill_victim_way as u32);
                        }
                    }
                }
                let mut pred_train_suppress = false;
                let mut ti = 0usize;
                while ti < train_count {
                    if trains[ti].index == set {
                        pred_train_suppress = true;
                    }
                    ti += 1;
                }
                let span_mask = if pro.use_bank_map {
                    pure::bank_map_mask(&pro.bank_map)
                } else {
                    pure::span_mask(pure::byte_offset(pro.vaddr), pro.size as usize)
                };
                next_pipe[pro.lane][0] = PairedSlot {
                    valid: true,
                    reserved: true,
                    pooled: false,
                    tid: pro.tid,
                    order: pro.order,
                    idx: pro.idx,
                    is_frag1: pro.is_frag1,
                    cflow_hint: pro.cflow_hint,
                    vaddr: pro.vaddr,
                    size: pro.size,
                    use_bank_map: pro.use_bank_map,
                    bank_map: pro.bank_map,
                    pred_valid: false,
                    pred_way: 0,
                    outcome: PAIRED_UNDECIDED,
                    paddr: 0,
                    hit: false,
                    hit_way_valid: false,
                    hit_way: 0,
                    staged_hit: false,
                    sbuf_cover: false,
                    miss: false,
                    hazard_retry: false,
                    data_on_time: false,
                    spec_captured: false,
                    spec_generation: 0,
                    pred_match,
                    c0_clear_mask,
                    pred_train_suppress,
                    span_mask,
                    tag_row_tag,
                    tag_row_valid,
                    c0_fill_valid,
                    c0_fill_line,
                    c0_fill_way: refill_victim_way,
                    tag_match: 0,
                    staged_match: false,
                    staged_way: 0,
                    c0_fill_match: false,
                    sbuf_fresh_mask: 0,
                    hazard_c1: false,
                    hazard_snoop_c1: false,
                    payload_poison: false,
                };
            }
            work_paired_pipe = next_pipe;
        }

        // ---- Independent PL2 demands with the remaining budget
        // (spec 1.8). Older paired demands in Phase P claimed
        // first; a loser stays held and counts one eligible loss
        // toward MaxDeferrals promotion (3.8).
        {
            let mut li = 0usize;
            while li < N_RD {
                if let Some(req) = indep_issue[li] {
                    let mut bypass_slot: Option<usize> = None;
                    if !indep_issue_refill[li] {
                        let mut bi = 0usize;
                        while bi < L1D_BYPASS_DEPTH {
                            if !work_bypass[bi].valid {
                                bypass_slot = Some(bi);
                                break;
                            }
                            bi += 1;
                        }
                    }
                    if pl2_load_budget > 0
                        && self.l1d_pl2_load_req.rdy()
                        && (indep_issue_refill[li] || bypass_slot.is_some())
                    {
                        self.l1d_pl2_load_req.call(L1DPL2LoadReq { space: pure::key_space(req.paddr), tid: req.tid, order: req.order,
                            phys_addr: pure::key_pa(req.paddr),
                            size: req.size,
                            idx: req.idx,
                            is_frag1: req.is_frag1,
                            memory_type: req.memory_type,
                            want_refill: indep_issue_refill[li],
                            cflow_hint: req.cflow_hint,
                            bank_map: req.bank_map,
                            use_bank_map: req.use_bank_map,
                            excl: req.excl,
                        });
                        pl2_load_budget -= 1;
                        if let Some(bs) = bypass_slot {
                            work_bypass[bs] = BypassEntry {
                                valid: true,
                                tid: req.tid,
                                idx: req.idx,
                                is_frag1: req.is_frag1,
                            };
                        }
                        if indep_issue_refill[li] {
                            self.relay_snap_alloc(
                                &mut work_relay_snap,
                                &req,
                                intake_store_snap,
                            );
                        }
                        work_loads[li] = None;
                        work_held_load_defer[li] = 0;
                    } else if pl2_load_budget == 0 && self.l1d_pl2_load_req.rdy() {
                        if work_held_load_defer[li] < L1D_MAX_DEFERRALS {
                            work_held_load_defer[li] += 1;
                        }
                    }
                }
                li += 1;
            }
        }

        // ---- Phase C (§2.5/§2.6): Drain committed notifications & response FIFO ----
        // Snoop acknowledgment (1.18): one transfer, payload
        // stable under backpressure, exactly once. A resident
        // ack additionally waits until its departure notice
        // has transferred to CacheCtrl (spec 3.10); the wait
        // count reaches zero in the commit of that transfer,
        // so the ack emits in a later cycle than the notice.
        let mut snoop_ack_pop = false;
        if self.state_snoop_ack_count > 0
            && self.state_snoop_ack_wait[self.state_snoop_ack_head] == 0
            && self.snoop_inv_ack.rdy()
        {
            self.snoop_inv_ack
                .call(self.state_snoop_ack_data[self.state_snoop_ack_head]);
            snoop_ack_pop = true;
        }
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
                space: pure::key_space(self.state_evict_data[self.state_evict_head]),
                line_addr: pure::key_pa(self.state_evict_data[self.state_evict_head]),
                snoop_id: self.state_evict_id[self.state_evict_head],
            });
            evict_pop_count = 1;
        }

        // Per-channel emission widths (spec 1.6 load R in
        // total with paired presentations, 1.7 store 1) over
        // independent load/store storage (2.5): a stalled or
        // budget-exhausted channel retains its entries in
        // order and never blocks the other channel (4.3
        // same-cycle load/store transfer). Order within each
        // channel is FIFO order. A retained load result ages
        // toward its reserved shared-width slot.
        let load_budget = N_RD - paired_resp_count;
        let mut next_fifo_data = [RespEntry {
            chan: 0,
            tid: 0,
            key: 0,
            is_frag1: false,
            data: 0,
            beat_data: DCACHE_BEAT_ZERO,
            exok: false,
            fault: 0,
            cflow_hint: 0,
            retry: false,
            age: 0,
        }; RESP_DEPTH];
        let mut next_fifo_count = 0usize;
        let mut n_load = 0usize;
        let mut k = 0;
        while k < self.state_fifo_count {
            let mut e = self.state_fifo_data[self.state_fifo_head.wrapping_add(k) % RESP_DEPTH];
            let mut emitted = false;
            if e.chan == CHAN_LOAD && n_load < load_budget && self.lsq_dcache_load_resp.rdy() {
                self.lsq_dcache_load_resp.call(LoadDCacheResp {tid: e.tid,
                    idx: e.key,
                    is_frag1: e.is_frag1,
                    data: e.data,
                    fault: e.fault,
                    cflow_hint: e.cflow_hint,
                    beat_data: e.beat_data,
                    exok: e.exok,
                    retry: e.retry,
                });
                n_load = n_load.wrapping_add(1);
                emitted = true;
            }
            if !emitted {
                if e.age < L1D_MAX_DEFERRALS {
                    e.age = e.age.wrapping_add(1);
                }
                next_fifo_data[next_fifo_count] = e;
                next_fifo_count = next_fifo_count.wrapping_add(1);
            }
            k += 1;
        }
        let mut fi = 0usize;
        while fi < fifo_push_count {
            next_fifo_data[next_fifo_count] = fifo_push[fi];
            next_fifo_count = next_fifo_count.wrapping_add(1);
            fi += 1;
        }
        let mut next_store_fifo_data = [RespEntry {
            chan: 0,
            tid: 0,
            key: 0,
            is_frag1: false,
            data: 0,
            beat_data: DCACHE_BEAT_ZERO,
            exok: false,
            fault: 0,
            cflow_hint: 0,
            retry: false,
            age: 0,
        }; L1D_STORE_RESP_DEPTH];
        let mut next_store_fifo_count = 0usize;
        let mut n_store = 0usize;
        let mut k = 0;
        while k < self.state_store_fifo_count {
            let e = self.state_store_fifo_data[k];
            let mut emitted = false;
            if n_store < 1 && self.lsq_dcache_store_resp.rdy() {
                self.lsq_dcache_store_resp.call(StoreDCacheResp {tid: e.tid,
                    idx: e.key,
                    is_frag1: e.is_frag1,
                    fault: e.fault,
                    exok: e.exok,
                });
                n_store = n_store.wrapping_add(1);
                emitted = true;
            }
            if !emitted {
                next_store_fifo_data[next_store_fifo_count] = e;
                next_store_fifo_count = next_store_fifo_count.wrapping_add(1);
            }
            k += 1;
        }
        let mut fi = 0usize;
        while fi < store_push_count {
            next_store_fifo_data[next_store_fifo_count] = store_push[fi];
            next_store_fifo_count = next_store_fifo_count.wrapping_add(1);
            fi += 1;
        }

        // Relay snapshot maintenance across this cycle edge
        // (spec 3.5/3.9): age every WAIT_PL2 pool snapshot
        // and independent snapshot against this cycle's
        // absorb, drain, drop and recent-drain expiry, so
        // each snapshot equals the next cycle's Sbuffer-fresh
        // selected view before that cycle's rank-1 intake.
        // A drop clears covered bytes (recent forms retire
        // at commit too); a drain demotes live bytes to the
        // newer recent form; an absorb stamps its bytes live,
        // or newer-recent when it merged into the draining
        // entry. Blocked absorbs never reach the snapshot:
        // `intake_store_snap` is clear for them, exactly as
        // in the fresh view. Refill commits and snoops do
        // not mutate the Sbuffer view and need no action.
        {
            let drain_line = match sbuf_drain {
                Some(dr) => Some(self.state_sbuf[dr.entry_idx].line_addr),
                None => None,
            };
            let mut drop_line: [Option<u64>; 2] = [None, None];
            let mut ddi = 0usize;
            while ddi < 2 {
                if let Some(drop_i) = sbuf_drop_idx[ddi] {
                    drop_line[ddi] = Some(self.state_sbuf[drop_i].line_addr);
                }
                ddi += 1;
            }
            let intake_line = match intake_store_snap {
                Some(st) if pure::is_absorbable(&st) => {
                    Some(pure::line_addr_of(st.phys_addr))
                }
                _ => None,
            };
            let mut pi = 0usize;
            while pi < RESP_DEPTH {
                let mut dem = work_paired_pool[pi];
                if dem.valid && dem.state == DEMAND_WAIT_PL2 && dem.relay_valid {
                    let la = pure::line_addr_of(dem.paddr);
                    let drop_same = drop_line[0] == Some(la) || drop_line[1] == Some(la);
                    if drop_same && intake_line == Some(la) {
                        // Unreachable by the absorb interlocks
                        // (a same-line INVAL blocks absorb);
                        // fall back rather than guess.
                        dem.relay_valid = false;
                    } else {
                        let drain_same = drain_line == Some(la);
                        let (d, b, sc, bc, ttl) = pure::relay_age(
                            dem.data,
                            dem.beat_data,
                            dem.relay_scalar_cover,
                            dem.payload_cover,
                            dem.relay_ttl,
                            drain_same,
                            drop_same,
                        );
                        let (d, b, sc, bc, ttl) = pure::relay_merge_store(
                            d,
                            b,
                            sc,
                            bc,
                            ttl,
                            dem.paddr,
                            dem.size,
                            dem.use_bank_map,
                            &dem.bank_map,
                            intake_store_snap,
                            if drain_same { 2 } else { 3 },
                        );
                        dem.data = d;
                        dem.beat_data = b;
                        dem.relay_scalar_cover = sc;
                        dem.payload_cover = bc;
                        dem.relay_ttl = ttl;
                    }
                    work_paired_pool[pi] = dem;
                }
                pi += 1;
            }
            let mut si2 = 0usize;
            while si2 < L1D_RELAY_SNAP_DEPTH {
                let mut se = work_relay_snap[si2];
                if se.valid {
                    let la = pure::line_addr_of(se.paddr);
                    let drop_same = drop_line[0] == Some(la) || drop_line[1] == Some(la);
                    if drop_same && intake_line == Some(la) {
                        se.valid = false;
                    } else {
                        let drain_same = drain_line == Some(la);
                        let (d, b, sc, bc, ttl) = pure::relay_age(
                            se.data,
                            se.beat_data,
                            se.scalar_cover,
                            se.beat_cover,
                            se.relay_ttl,
                            drain_same,
                            drop_same,
                        );
                        let (d, b, sc, bc, ttl) = pure::relay_merge_store(
                            d,
                            b,
                            sc,
                            bc,
                            ttl,
                            se.paddr,
                            se.size,
                            se.use_bank_map,
                            &se.bank_map,
                            intake_store_snap,
                            if drain_same { 2 } else { 3 },
                        );
                        se.data = d;
                        se.beat_data = b;
                        se.scalar_cover = sc;
                        se.beat_cover = bc;
                        se.relay_ttl = ttl;
                    }
                    work_relay_snap[si2] = se;
                }
                si2 += 1;
            }
        }

        // Registered pool rank for the next cycle: each live
        // entry counts the entries that precede it in service
        // order (fast first, then age, then slot index). This
        // pairwise count is the commit-edge rank update; pool
        // service itself only scatters by rank.
        {
            let mut i = 0usize;
            while i < RESP_DEPTH {
                if work_paired_pool[i].valid {
                    let e = work_paired_pool[i];
                    let mut rank = 0usize;
                    let mut j = 0usize;
                    while j < RESP_DEPTH {
                        if j != i && work_paired_pool[j].valid {
                            let o = work_paired_pool[j];
                            let precedes = (o.fast && !e.fast)
                                || (o.fast == e.fast
                                    && (o.age < e.age || (o.age == e.age && j < i)));
                            if precedes {
                                rank += 1;
                            }
                        }
                        j += 1;
                    }
                    work_paired_pool[i].rank = rank as u8;
                }
                i += 1;
            }
        }

        ram_perf.microtag_writes = ram_perf
            .microtag_writes
            .wrapping_add((train_count * N_RD) as u64);
        // Data-bank 1RW overlap accounting (spec 0.2): write
        // banks are the refill commit (all sector banks of
        // the victim way) and the Sbuffer drain merge (masked
        // sector banks of the merge way); read banks are the
        // granted independent reads and fast/pool read grants
        // from the reservation scan (a registered payload
        // presents from its register and grants no read).
        // Arbitration separates every pair: independent
        // reads defer against a granted fill write, a
        // predicted drain merge and a promoted drain merge;
        // the scan withholds a C3 fast grant and a due pool
        // lookup grant from the fill/drain write banks
        // (status revoked before it issues for a fill,
        // payload registration skipped for a drain, bank
        // retry for the pool entry), while a promoted pool
        // entry or promoted drain merge defers the fill
        // whole; and a drain defers whole against a granted
        // read, a granted independent read or the fill
        // write. A nonzero count therefore names an
        // arbitration residue, never an expected overlap.
        let mut data_1rw_violation_count = 0usize;
        {
            let mut write_banks = [usize::MAX; 8];
            let mut write_count = 0usize;
            if let Some(rc) = refill_commit {
                let rc_index = pure::extract_index(rc.line_addr, NUM_SETS);
                let mut sec = 0usize;
                while sec < 4 {
                    write_banks[write_count] =
                        pure::bank_id(rc_index, rc.way, sec, NUM_SETS, ASSOC);
                    write_count += 1;
                    sec += 1;
                }
            }
            if let Some(dr) = sbuf_drain {
                if let Some(mi) = dr.merge_index {
                    let mut sec = 0usize;
                    while sec < 4 {
                        let sector_mask = if sec == 3 {
                            dr.line_mask >> 48
                        } else {
                            (dr.line_mask >> (sec * 16)) & 0xFFFF
                        };
                        if sector_mask != 0 && write_count < 8 {
                            write_banks[write_count] =
                                pure::bank_id(mi, dr.merge_way, sec, NUM_SETS, ASSOC);
                            write_count += 1;
                        }
                        sec += 1;
                    }
                }
            }
            let mut wi = 0usize;
            while wi < write_count {
                let wb = write_banks[wi];
                let mut wj = wi + 1;
                while wj < write_count {
                    if write_banks[wj] == wb {
                        data_1rw_violation_count += 1;
                    }
                    wj += 1;
                }
                let mut ci = 0usize;
                while ci < indep_claimed_count {
                    if indep_claimed[ci].0 == wb {
                        data_1rw_violation_count += 1;
                    }
                    ci += 1;
                }
                let mut ci = 0usize;
                while ci < reserved_fast_count {
                    if reserved_fast_banks[ci] == wb {
                        data_1rw_violation_count += 1;
                    }
                    ci += 1;
                }
                let mut ci = 0usize;
                while ci < reserved_pool_count {
                    if reserved_pool_banks[ci] == wb {
                        data_1rw_violation_count += 1;
                    }
                    ci += 1;
                }
                wi += 1;
            }
        }

        self.next_step.set(L1DStepDelta {
            next_fifo_data,
            next_fifo_count,
            next_store_fifo_data,
            next_store_fifo_count,
            evict_pop_count,
            evict_push_count,
            evict_push,
            evict_push_id,
            ack_pop_count,
            ack_push_count,
            ack_push,
            inval_count,
            invals,
            next_snoop: work_snoop,
            next_sbuf_attempted: work_sbuf_attempted,
            snoop_ack_pop,
            snoop_ack_push,
            snoop_ack_push_wait,
            sbuf_absorb,
            sbuf_drop_idx,
            sbuf_drain,
            touch_count,
            touches,
            refill_commit,
            maint_pub_write,
            next_maint_pub,
            refill_lane_defer,
            ram_perf,
            data_1rw_violation_count,
            next_held_load: work_loads,
            next_held_load_defer: work_held_load_defer,
            next_sbuf_defer,
            next_fill_defer,
            next_held_store: work_store,
            next_held_pl2_load_resp: work_pl2_loads,
            next_held_pl2_store_resp: work_pl2_store,
            next_held_ctrl_cmd: work_ctrl,
            next_maint_q: work_maint_q,
            next_maint_defer_store: work_maint_defer_store,
            next_maint_defer_ctrl: work_maint_defer_ctrl,
            next_maint_defer_snoop: work_maint_defer_snoop,
            next_bypass: work_bypass,
            next_relay_snap: work_relay_snap,
            next_paired_pipe: work_paired_pipe,
            next_paired_pool: work_paired_pool,
            next_paired_stamp: work_paired_stamp,
            next_spec_gen: work_spec_gen,
            train_count,
            trains,
        });
    }

    #[commit]
    pub fn commit(&mut self) {
        let idx_bits = self.index_bits;
        let a_lvls = self.assoc_levels;
        let s_lvls = self.sbuf_levels;

        if let Some(d) = self.next_step.try_consume() {
            // 1. Response storage after per-channel emission.
            self.state_fifo_data = d.next_fifo_data;
            self.state_fifo_head = 0;
            self.state_fifo_count = d.next_fifo_count;
            self.state_store_fifo_data = d.next_store_fifo_data;
            self.state_store_fifo_count = d.next_store_fifo_count;
            self.state_held_load_defer = d.next_held_load_defer;
            self.state_sbuf_defer = d.next_sbuf_defer;
            self.state_fill_defer = d.next_fill_defer;
            if d.data_1rw_violation_count > 0 {
                ratchet::probe!(
                    self.state_data_1rw_violations
                        += d.data_1rw_violation_count as u64
                );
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
                self.state_evict_id[dst] = d.evict_push_id[ei];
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
                let dst = self.state_ack_head.wrapping_add(self.state_ack_count) % L1D_ACK_Q_DEPTH;
                self.state_ack_data[dst] = d.ack_push[ai];
                self.state_ack_count = self.state_ack_count.wrapping_add(1);
                ai += 1;
            }

            // Snoop slot, ack queue and stalled-drain marks.
            self.state_snoop = d.next_snoop;
            self.state_sbuf_attempted = d.next_sbuf_attempted;
            if d.snoop_ack_pop && self.state_snoop_ack_count > 0 {
                self.state_snoop_ack_head =
                    self.state_snoop_ack_head.wrapping_add(1) % L1D_SNOOP_ACK_Q_DEPTH;
                self.state_snoop_ack_count = self.state_snoop_ack_count.wrapping_sub(1);
            }
            // Each departure-notice transfer this cycle counts
            // toward every ack queued before it (spec 3.10).
            // An ack pushed this cycle already accounted for
            // this cycle's pop in its wait, so it is stored
            // after the decrement and never double-counts.
            if d.evict_pop_count > 0 {
                let mut wi = 0;
                while wi < self.state_snoop_ack_count {
                    let at = self.state_snoop_ack_head.wrapping_add(wi)
                        % L1D_SNOOP_ACK_Q_DEPTH;
                    self.state_snoop_ack_wait[at] =
                        self.state_snoop_ack_wait[at].saturating_sub(d.evict_pop_count);
                    wi += 1;
                }
            }
            if let Some(ack) = d.snoop_ack_push {
                let dst = self
                    .state_snoop_ack_head
                    .wrapping_add(self.state_snoop_ack_count)
                    % L1D_SNOOP_ACK_Q_DEPTH;
                self.state_snoop_ack_data[dst] = ack;
                self.state_snoop_ack_wait[dst] = d.snoop_ack_push_wait;
                self.state_snoop_ack_count = self.state_snoop_ack_count.wrapping_add(1);
            }

            // 3. CBO invalidations (before refill commit).
            let mut ii = 0;
            while ii < d.inval_count {
                let iv = d.invals[ii];
                self.state_tag_valid[iv.index][iv.way] = false;
                // Replacement/invalidation clears prediction
                // validity (spec 2.9).
                self.state_microtag_valid[iv.index][iv.way] = false;
                ii += 1;
            }

            // 4. Sbuffer commit: absorb, INVAL drop, drain free + local masked merge.
            if let Some(ab) = d.sbuf_absorb {
                let idx = ab.entry_idx;
                if ab.alloc {
                    self.state_sbuf[idx] = SbufEntry {
                        valid: true,
                        tid: ab.tid,
                        order: ab.order,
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
                self.state_sbuf[idx].tid = ab.tid;
                self.state_sbuf[idx].order = ab.order;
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
                    tid: 0,
                    order: 0,
                    line_addr: dr_la,
                    line_data: dr.line_data,
                    line_mask: dr.line_mask,
                    ordered: false,
                    stamp: 0,
                };
                self.state_sbuf[dr.entry_idx].valid = false;
                if let Some(mi) = dr.merge_index {
                    if self.state_tag_valid[mi][dr.merge_way] {
                        // Masked sector merge (spec 2.7): only
                        // sectors with selected bytes activate.
                        let mut sec = 0usize;
                        while sec < L1D_SECTORS_PER_LINE {
                            let sector_mask =
                                (dr.line_mask >> (sec * L1D_SECTOR_BYTES)) & 0xFFFF;
                            if sector_mask != 0 {
                                let g =
                                    pure::data_group(mi, dr.merge_way, sec, NUM_SETS, ASSOC);
                                let sl =
                                    pure::data_slice(mi, dr.merge_way, sec, NUM_SETS, ASSOC);
                                let mut i = 0usize;
                                while i < L1D_SECTOR_BYTES {
                                    if (sector_mask >> i) & 1 != 0 {
                                        self.state_data_bank[g][sl][mi][i] =
                                            dr.line_data[sec * L1D_SECTOR_BYTES + i];
                                    }
                                    i += 1;
                                }
                            }
                            sec += 1;
                        }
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

            // 6. Staged-fill publication (spec 0.2/2.3/2.8/3.4),
            // split across two cycles for 1RW arbitration: a
            // pending maintenance publication writes the
            // maintenance replica and sets the shared valid
            // bit last; a new fill writes the lane replicas
            // and data sectors, clearing the old valid bit
            // before the first overwrite on a replacement.
            // A lookup therefore never combines a tag of one
            // line with data of another.
            if let Some(pub_slot) = d.maint_pub_write {
                let index = pure::extract_index(pub_slot.line_addr, NUM_SETS);
                let tg = pure::extract_tag(pub_slot.line_addr, idx_bits);
                let bank = pure::tag_bank(index);
                let row = pure::tag_row(index);
                self.state_tag_maint[bank][row][pub_slot.way] = tg;
                let mut lane = 0usize;
                while lane < N_RD {
                    if (pub_slot.lane_mask >> lane) & 1 != 0 {
                        self.state_tag_lane[lane][bank][row][pub_slot.way] = tg;
                    }
                    lane += 1;
                }
                self.state_tag_valid[index][pub_slot.way] = true;
                self.state_repl_bits[index] = pure::plru_touch_bits(
                    self.state_repl_bits[index],
                    pub_slot.way,
                    a_lvls,
                );
            }
            if let Some(slot) = d.refill_commit {
                if slot.valid && !slot.suppressed {
                    let index = pure::extract_index(slot.line_addr, NUM_SETS);
                    let tg = pure::extract_tag(slot.line_addr, idx_bits);
                    let way = slot.way;
                    let bank = pure::tag_bank(index);
                    let row = pure::tag_row(index);
                    if self.state_tag_valid[index][way] && self.maint_tag(index, way) != tg {
                        // Replacement: old valid clears first;
                        // prediction validity clears with it
                        // (2.9). A same-line refresh keeps both.
                        self.state_tag_valid[index][way] = false;
                        self.state_microtag_valid[index][way] = false;
                    }
                    let mut lane = 0usize;
                    while lane < N_RD {
                        if (d.refill_lane_defer >> lane) & 1 == 0 {
                            self.state_tag_lane[lane][bank][row][way] = tg;
                        }
                        lane += 1;
                    }
                    let mut sec = 0usize;
                    while sec < L1D_SECTORS_PER_LINE {
                        if (slot.written_sectors >> sec) & 1 != 0 {
                            let g = pure::data_group(index, way, sec, NUM_SETS, ASSOC);
                            let sl = pure::data_slice(index, way, sec, NUM_SETS, ASSOC);
                            let mut i = 0usize;
                            while i < L1D_SECTOR_BYTES {
                                self.state_data_bank[g][sl][index][i] =
                                    slot.line_data[sec * L1D_SECTOR_BYTES + i];
                                i += 1;
                            }
                        }
                        sec += 1;
                    }
                    // The shared valid bit sets next cycle
                    // with the maintenance replica write
                    // (2.8), only for a complete sector mask;
                    // a refresh keeps its valid bit, whose
                    // maintenance tag already names the line.
                    if slot.written_sectors != L1D_SECTOR_MASK_ALL {
                        self.state_tag_valid[index][way] = false;
                    }
                }
            }
            probe!(
                self.state_ram_perf = pure::ram_perf_add(self.state_ram_perf, d.ram_perf)
            );

            // 7. Held requests.
            self.state_maint_pub = d.next_maint_pub;
            self.state_held_load = d.next_held_load;
            self.state_held_store = d.next_held_store;
            self.state_held_pl2_load_resp = d.next_held_pl2_load_resp;
            self.state_held_pl2_store_resp = d.next_held_pl2_store_resp;
            self.state_held_ctrl_cmd = d.next_held_ctrl_cmd;
            self.state_maint_q = d.next_maint_q;
            self.state_maint_defer_store = d.next_maint_defer_store;
            self.state_maint_defer_ctrl = d.next_maint_defer_ctrl;
            self.state_maint_defer_snoop = d.next_maint_defer_snoop;
            self.state_bypass = d.next_bypass;
            self.state_relay_snap = d.next_relay_snap;
            self.state_paired_pipe = d.next_paired_pipe;
            self.state_paired_pool = d.next_paired_pool;
            self.state_paired_stamp = d.next_paired_stamp;
            self.state_spec_gen = d.next_spec_gen;

            // 8. Predictor training (spec 2.9): update every lane
            // replica together, only if the physical line still
            // occupies the way; a conflicting replacement or
            // invalidation above discards the update.
            let mut tri = 0;
            while tri < d.train_count {
                let tr = d.trains[tri];
                if self.state_tag_valid[tr.index][tr.way]
                    && self.maint_tag(tr.index, tr.way) == tr.tag
                {
                    let mut lane = 0;
                    while lane < N_RD {
                        self.state_microtag[lane][tr.index][tr.way] = tr.fingerprint;
                        lane += 1;
                    }
                    self.state_microtag_valid[tr.index][tr.way] = true;
                }
                tri += 1;
            }
        }
    }
}

/// Boundary sink for the snoop acknowledgment in block tests
/// that do not drive the snoop port: counts acknowledgments.
/// Every caller must bind before elaboration, so standalone
/// L1DCache harnesses bind `snoop_inv_ack` here; compositions
/// bind it to PL2 (directly or through the bridge).
#[cl_component]
pub struct SnoopAckSinkCL {
    #[state(default = 0)]
    pub state_count: usize,
    #[pending]
    q: ratchet::PendingBatch<SnoopInvAck, 8>,
}

impl SnoopAckSinkCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl SnoopAckSinkCL {
    #[callee]
    pub fn snoop_inv_ack_in(&mut self, _m: SnoopInvAck) {
        self.q.push(_m);
    }
    #[commit]
    pub fn commit(&mut self) {
        for _ in self.q.drain() {
            self.state_count += 1;
        }
    }
}

/// Bind the L1DCache snoop acknowledgment to a boundary sink.
pub fn bind_l1d_snoop_ack_sink<
    const NUM_SETS: usize,
    const ASSOC: usize,
    const N_RD: usize,
    const RESP_DEPTH: usize,
    const NUM_SBUF: usize,
    const TAG_ROWS: usize,
>(
    dut: &ratchet::CompHandle<L1DCacheCL<NUM_SETS, ASSOC, N_RD, RESP_DEPTH, NUM_SBUF, TAG_ROWS>>,
    sink: &ratchet::CompHandle<SnoopAckSinkCL>,
) {
    ratchet::bind(
        &mut dut.borrow_mut().snoop_inv_ack,
        sink,
        SnoopAckSinkCL::snoop_inv_ack_in_ref(),
    );
}

/// Boundary sink for the speculative PL2 ports (PL2 spec 1.1)
/// when no PL2 is composed: every offer is refused capture, so
/// paired demands keep the ordinary C2 request path exactly, and
/// no resolution can arise. Block rigs bind this; compositions
/// with a PL2 bind the real capture/resolve callees instead.
#[cl_component]
pub struct SpecLookupSinkCL {
    #[probe(state, layer = "debug", default = 0)]
    pub state_offers: ratchet::ProbeState<u64>,
    #[pending]
    q: PendingBatch<u8, 64>,
}

impl SpecLookupSinkCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl SpecLookupSinkCL {
    #[callee(vis = bypass)]
    pub fn pl2_lookup_in(&mut self, _offer: Pl2LookupOffer) -> bool {
        self.q.push(1);
        false
    }
    #[callee(vis = bypass)]
    pub fn pl2_resolve_in(&mut self, _resolve: Pl2Resolve) {
        self.q.push(2);
    }
    #[commit]
    pub fn commit(&mut self) {
        for _m in self.q.drain() {
            ratchet::probe!(self.state_offers += 1);
        }
    }
}

/// Bind the L1D speculative offer/resolve ports to a refusing
/// boundary sink (see `SpecLookupSinkCL`).
pub fn bind_spec_lookup_sink<
    const NUM_SETS: usize,
    const ASSOC: usize,
    const N_RD: usize,
    const RESP_DEPTH: usize,
    const NUM_SBUF: usize,
    const TAG_ROWS: usize,
>(
    dut: &ratchet::CompHandle<L1DCacheCL<NUM_SETS, ASSOC, N_RD, RESP_DEPTH, NUM_SBUF, TAG_ROWS>>,
    sink: &ratchet::CompHandle<SpecLookupSinkCL>,
) {
    let mut d = dut.borrow_mut();
    ratchet::bind(
        &mut d.pl2_lookup,
        sink,
        SpecLookupSinkCL::pl2_lookup_in_ref(),
    );
    ratchet::bind(
        &mut d.pl2_resolve,
        sink,
        SpecLookupSinkCL::pl2_resolve_in_ref(),
    );
}
