//! PL2 CHI-E.b RN-F control plane + speculative-lookup resolution
//! (PL2 spec sections 1.1, 2.1-2.4, 3.1-3.3, 3.8, 3.10, 4, 5;
//! ADR-0006, ADR-0007; gap-closure slices I3 + I4).
//!
//! Scope of this module (sound subset, deliberately bounded):
//! - Q5 production geometry / Q3 CHI profile bound from the spec
//!   defaults (section 7): 1 MiB, C=2 clusters, K=4 banks/cluster,
//!   U=2 tag subbanks/bank, W=8 ways, B=64 B line, S=16 B sector,
//!   PA 50 bits, 2048 sets, 128 transaction entries (16/bank),
//!   8 snoop slots, F=32 B CHI data beats. The link-determined
//!   widths (section 7.2) are bound here as TxnID=10, NodeID=7,
//!   DBID=10 bits: 10-bit TxnID covers 128 live transactions plus
//!   copyback/maintenance identities with headroom for
//!   generation-distinct reuse; these are profile constants to
//!   re-bind at fabric integration, not spec requirements.
//! - I3: C1 capture / C2 grant+single retry / C3 keep-cancel
//!   resolution (sections 1.1, 3.1, 4.1), way predictor (3.2),
//!   return-hint eligibility (4.2). Before keep, a capture can
//!   produce no data read, replacement change, predictor training,
//!   reservation or CHI request: the capture type carries no such
//!   effect and `resolve` is the only exit that can create a demand.
//! - I4: inclusive I/D presence directory with two-phase
//!   back-invalidation (2.4), victim ranking by presence (3.3),
//!   snoop families with final-state/data/dirty-transfer decisions
//!   (5.3), external-invalidation exactly-once release event
//!   (5.4), DVM two-part routing (5.3), outbound CHI transaction
//!   identity/credit/response obligations (5.2) and request
//!   selection by intent+state (5.1).
//!
//! The integrated `PL2CacheCL` snoop engine reuses
//! `snoop_decision` from this module and drives the internal
//! L1D/ICache back-invalidation and release-event path; the
//! directory below remains the standalone reference model.
//!
//! Residue (named, not silently dropped): sector-RAM
//! datapath, waiter merging, reserved-way generations and
//! copyback/refill data buffers (2.3, 3.3-3.4 data side); exact
//! CHI-E.b snoopee response encodings (decisions here are
//! state/data/dirty outcomes, encodings belong to the RN-F
//! adapter); uncached order (I6).
//!
//! All structures are fixed-size arrays; no allocation, so the
//! control plane stays in the synthesizable subset the CL model
//! targets. Errors are returned, never panics, on protocol misuse
//! so the UVM scoreboard can check refusal paths.

use crate::cl::types::MEM_TYPE_CACHEABLE;
use ratchet::ClTrace;

// ---------------------------------------------------------------- profile

/// Production geometry + bound CHI profile (spec section 7, Q3/Q5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChiProfile {
    pub capacity_bytes: usize,
    pub clusters: usize,
    pub banks_per_cluster: usize,
    pub subbanks_per_bank: usize,
    pub ways: usize,
    pub line_bytes: usize,
    pub sector_bytes: usize,
    pub pa_width: u32,
    pub num_sets: usize,
    pub sets_per_bank: usize,
    pub tag_width: u32,
    pub txn_entries: usize,
    pub entries_per_bank: usize,
    pub demand_reserve: usize,
    pub write_reserve: usize,
    pub waiters_per_bank: usize,
    pub snoop_slots: usize,
    pub snoop_intake_depth: usize,
    pub store_buffers: usize,
    pub copyback_buffers: usize,
    pub refill_buffers: usize,
    pub snoop_data_buffers: usize,
    pub chi_data_bytes: usize,
    pub load_lanes: usize,
    pub age_limit: usize,
    pub confidence_bits: u32,
    pub predictor_threshold: u8,
    pub predictor_entries: usize,
    pub presence_bits: usize,
    pub txn_id_bits: u32,
    pub node_id_bits: u32,
    pub dbid_bits: u32,
}

pub const PRODUCTION_PROFILE: ChiProfile = ChiProfile {
    capacity_bytes: 1024 * 1024,
    clusters: 2,
    banks_per_cluster: 4,
    subbanks_per_bank: 2,
    ways: 8,
    line_bytes: 64,
    sector_bytes: 16,
    pa_width: 50,
    num_sets: 2048,
    sets_per_bank: 256,
    tag_width: 33,
    txn_entries: 128,
    entries_per_bank: 16,
    demand_reserve: 2,
    write_reserve: 2,
    waiters_per_bank: 32,
    snoop_slots: 8,
    snoop_intake_depth: 8,
    store_buffers: 16,
    copyback_buffers: 8,
    refill_buffers: 8,
    snoop_data_buffers: 4,
    chi_data_bytes: 32,
    load_lanes: 3,
    age_limit: 8,
    confidence_bits: 2,
    predictor_threshold: 2,
    predictor_entries: 2048,
    presence_bits: 32768,
    txn_id_bits: 10,
    node_id_bits: 7,
    dbid_bits: 10,
};

impl ChiProfile {
    /// Section 7 internal consistency: powers of two, integral
    /// quotients, nonzero shared/protected capacities, ID space
    /// covers live transactions.
    pub fn validate(&self) -> Result<(), ChiError> {
        let p = self;
        let pow2 = |n: usize| n.is_power_of_two();
        if !(pow2(p.clusters)
            && pow2(p.banks_per_cluster)
            && pow2(p.subbanks_per_bank)
            && pow2(p.ways)
            && pow2(p.line_bytes)
            && pow2(p.sector_bytes)
            && pow2(p.num_sets))
        {
            return Err(ChiError::BadProfile);
        }
        if p.capacity_bytes != p.num_sets * p.ways * p.line_bytes
            || p.sets_per_bank * p.clusters * p.banks_per_cluster != p.num_sets
            || p.txn_entries != p.entries_per_bank * p.clusters * p.banks_per_cluster
            || p.presence_bits != 2 * p.capacity_bytes / p.line_bytes
            || p.predictor_entries != p.num_sets
            || p.line_bytes % p.sector_bytes != 0
            || p.line_bytes % p.chi_data_bytes != 0
        {
            return Err(ChiError::BadProfile);
        }
        // Tag width T = PAWidth - log2(B * NumSets) (7.1).
        let idx_bits = (p.line_bytes * p.num_sets).trailing_zeros();
        if p.pa_width <= idx_bits || p.tag_width != p.pa_width - idx_bits {
            return Err(ChiError::BadProfile);
        }
        // Shared remainder + protected reserves nonzero (2.3, 7.2).
        if p.demand_reserve == 0
            || p.write_reserve == 0
            || p.entries_per_bank <= p.demand_reserve + p.write_reserve
            || p.snoop_slots == 0
            || p.snoop_data_buffers == 0
            || p.copyback_buffers == 0
            || p.refill_buffers == 0
        {
            return Err(ChiError::BadProfile);
        }
        if (1usize << p.txn_id_bits) <= p.txn_entries
            || p.predictor_threshold == 0
            || p.predictor_threshold > (1u8 << p.confidence_bits) - 1
        {
            return Err(ChiError::BadProfile);
        }
        Ok(())
    }
    pub fn beats_per_line(&self) -> usize {
        self.line_bytes / self.chi_data_bytes
    }
    pub fn predictor_bits(&self) -> usize {
        // NumSets x (1 + log2(W) + ConfidenceBits) (7.1) = 12288.
        self.predictor_entries
            * (1 + self.ways.trailing_zeros() as usize + self.confidence_bits as usize)
    }
}

/// Section 2.1 physical mapping under the production geometry.
/// Returns (cluster, bank, set_within_bank, subbank, tag_row, tag).
pub fn map_pa(pa: u64) -> (usize, usize, usize, usize, usize, u64) {
    let p = &PRODUCTION_PROFILE;
    let line = pa >> 6; // L = floor(PA / B)
    let cluster = (line as usize) % p.clusters;
    let bank = ((line as usize) / p.clusters) % p.banks_per_cluster;
    let set = ((line as usize) / (p.clusters * p.banks_per_cluster)) % p.sets_per_bank;
    let subbank = set % p.subbanks_per_bank;
    let tag_row = set / p.subbanks_per_bank;
    let tag = line / p.num_sets as u64;
    (cluster, bank, set, subbank, tag_row, tag)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChiError {
    BadProfile,
    BadLane,
    UnknownLookup,
    ResolveTiming,
    GrantTiming,
    DuplicateGrant,
    NoLiveResult,
    NotResident,
    BlockedByBackInv,
    NeedVictimWithdrawal,
    DirtySinkRequired,
    BackInvIncomplete,
    ReleaseEventPending,
    SnoopSlotsFull,
    UnknownSnoop,
    DuplicateAck,
    DrainPrecedence,
    TxnTableFull,
    UnknownTxn,
    ProtocolError,
    DuplicateBeat,
    ObligationsPending,
    NoProtocolCredit,
    LinkCreditExhausted,
    DvmIncomplete,
    UnknownDvm,
    IllegalTransition,
    CasQueueFull,
    UnknownCas,
    CasNotHead,
    CasNotExcluded,
    CasSnoopLive,
    CasNoUnique,
    /// Snoop deferred: a PTE CAS holds the short local exclusion
    /// for this key (3.6 atomic point). Retry after the atomic
    /// step; no snoop slot or release event was consumed.
    CasExcluded,
}

// ---------------------------------------------------------------- line key

/// Line key: aligned PA + CHI address space (section 0). All local
/// comparisons use the same key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LineKey {
    pub space: u8,
    pub line_addr: u64,
}

impl LineKey {
    pub fn from_pa(space: u8, pa: u64) -> Self {
        LineKey {
            space,
            line_addr: pa & !63,
        }
    }
    pub fn line_number(&self) -> u64 {
        self.line_addr >> 6
    }
}

/// Stable coherence states (5.1): I, SC, UC, SD, UD.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub enum CohState {
    Invalid,
    SharedClean,
    UniqueClean,
    SharedDirty,
    UniqueDirty,
}

impl CohState {
    pub fn is_valid(&self) -> bool {
        *self != CohState::Invalid
    }
    pub fn is_dirty(&self) -> bool {
        matches!(self, CohState::SharedDirty | CohState::UniqueDirty)
    }
    pub fn is_unique(&self) -> bool {
        matches!(self, CohState::UniqueClean | CohState::UniqueDirty)
    }
    /// Only a Unique copy permits local modification (5.1).
    pub fn permits_write(&self) -> bool {
        self.is_unique()
    }
    pub fn permits_read(&self) -> bool {
        self.is_valid()
    }
    pub fn clean_counterpart(&self) -> CohState {
        match self {
            CohState::UniqueDirty => CohState::UniqueClean,
            CohState::SharedDirty => CohState::SharedClean,
            s => *s,
        }
    }
    pub fn shared_counterpart(&self) -> CohState {
        match self {
            CohState::UniqueDirty => CohState::SharedDirty,
            CohState::UniqueClean => CohState::SharedClean,
            s => *s,
        }
    }
}

/// Which L1 a presence bit / back-invalidation targets (2.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum L1Kind {
    Instruction,
    Data,
}

// ---------------------------------------------------------------- predictor

/// Packed predictor entry: valid(1) | way(3) | confidence(2) = 6
/// bits (7.1). Shared with the `PL2CacheCL` array hook.
pub const PRED_THRESHOLD: u8 = 2;
pub const PRED_CONF_MAX: u8 = 3;

pub fn pred_pack(valid: bool, way: usize, conf: u8) -> u8 {
    ((valid as u8) << 5) | (((way as u8) & 0x7) << 2) | (conf & 0x3)
}
pub fn pred_valid(e: u8) -> bool {
    e & 0x20 != 0
}
pub fn pred_way(e: u8) -> usize {
    ((e >> 2) & 0x7) as usize
}
pub fn pred_conf(e: u8) -> u8 {
    e & 0x3
}

/// At/above Threshold a valid entry can select sectors (3.2);
/// below it (or invalid) the verified path is selected.
pub fn pred_predict_packed(e: u8) -> Option<usize> {
    if pred_valid(e) && pred_conf(e) >= PRED_THRESHOLD {
        Some(pred_way(e))
    } else {
        None
    }
}

/// Training on a verified demand hit only (3.2): correct
/// prediction increments to saturation; a matching low-confidence
/// entry also increments; a different way replaces the prediction
/// with initial confidence one; an invalid entry takes the
/// verified way with confidence one.
pub fn pred_train_packed(e: u8, verified_way: usize) -> u8 {
    if !pred_valid(e) {
        return pred_pack(true, verified_way, 1);
    }
    if pred_way(e) == verified_way {
        let c = pred_conf(e).saturating_add(1).min(PRED_CONF_MAX);
        pred_pack(true, verified_way, c)
    } else {
        pred_pack(true, verified_way, 1)
    }
}

/// Predictor index: fold the physical line number by XOR into the
/// row width (3.2).
pub fn fold_index(line_number: u64, bits: u32) -> usize {
    let mask = if bits >= 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    };
    let mut x = line_number;
    let mut acc = 0u64;
    while x != 0 {
        acc ^= x & mask;
        x >>= bits;
    }
    (acc & mask) as usize
}

/// Way predictor, one entry per set at production geometry
/// (16 subbanks x 128 rows; flattened here, index folds the line
/// number so subbank rows stay disjoint in effect).
#[derive(Clone, Debug)]
pub struct WayPredictor<const ENTRIES: usize = 2048> {
    entries: [u8; ENTRIES],
}

impl<const ENTRIES: usize> Default for WayPredictor<ENTRIES> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const ENTRIES: usize> WayPredictor<ENTRIES> {
    pub fn new() -> Self {
        assert!(ENTRIES.is_power_of_two() && ENTRIES >= 2);
        WayPredictor {
            entries: [0; ENTRIES],
        }
    }
    pub fn reset(&mut self) {
        self.entries = [0; ENTRIES];
    }
    fn idx(&self, key: LineKey) -> usize {
        fold_index(key.line_number(), ENTRIES.trailing_zeros())
    }
    pub fn peek(&self, key: LineKey) -> u8 {
        self.entries[self.idx(key)]
    }
    pub fn predict(&self, key: LineKey) -> Option<usize> {
        pred_predict_packed(self.peek(key))
    }
    /// Only a verified demand hit trains (3.2). Cancelled
    /// lookups, misses, snoops, maintenance, copybacks and
    /// PL2-only prefetches never call this.
    pub fn train_verified_hit(&mut self, key: LineKey, verified_way: usize) {
        let i = self.idx(key);
        self.entries[i] = pred_train_packed(self.entries[i], verified_way);
    }
}

// ------------------------------------------------- speculative lookup (I3)

/// Reference schedule edges (4.1), relative to the C0 VA prologue.
pub const C_OFFER: u64 = 1;
pub const C_GRANT: u64 = 2;
pub const C_RESOLVE: u64 = 3;
pub const C_RESULT_PREDICTED: u64 = 9;
pub const C_RESULT_VERIFIED_LO: u64 = 10;
pub const C_RESULT_VERIFIED_HI: u64 = 11;

/// Load-lane demand fields carried by a C1 offer (1.1; identity
/// fields follow the L1D load key).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LookupReq {
    pub space: u8,
    pub phys_addr: u64,
    pub size: u8,
    pub idx: usize,
    pub is_frag1: bool,
    pub cflow_hint: usize,
    pub want_refill: bool,
    pub memory_type: u8,
    /// Missing translation / fault / annulment creates no offer
    /// (3.1); the offer is refused capture, L1D keeps its echo.
    pub eligible: bool,
}

/// Speculative lookup identity: lane + acceptance edge +
/// generation (1.1). Generation prevents key reuse aliasing a
/// live pipeline slot, retry or response (0.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LookupId {
    pub lane: usize,
    pub accept_cycle: u64,
    pub generation: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GrantState {
    NotTried,
    Granted,
    FailedOnce,
    RetryGranted,
    RetryFailed,
}

#[derive(Clone, Copy, Debug)]
struct Capture {
    id: LookupId,
    req: LookupReq,
    grant: GrantState,
    /// Tag/predictor result is live and not revoked.
    live_result: bool,
    hit_way: Option<usize>,
    predicted_way: Option<usize>,
    /// Snoop revoked the provisional match (5.4); slot preserved.
    revoked: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolveOutcome {
    /// Cancel: discard all lookup results; no PL2 result, no CHI
    /// request, no predictor training, no reservation (3.1).
    Cancelled { id: LookupId },
    /// Keep with live results: continue the verified demand path.
    /// `hit_way` is the full-tag-verified way; a wrong prediction
    /// is reported via `prediction_correct = false` and the data
    /// must be re-read under a new grant (3.2).
    KeepVerified {
        id: LookupId,
        req: LookupReq,
        hit_way: Option<usize>,
        predicted_way: Option<usize>,
        prediction_correct: bool,
    },
    /// Keep without live results (lost grants, revoked match, or
    /// result not yet live): same request enters confirmed
    /// service (3.1). A late result for this identity is stale.
    KeepConfirmed { id: LookupId, req: LookupReq },
}

/// C1 capture / C2 grant+retry / C3 resolve tracker, one slot per
/// fast lane (R=3 production). A capture reserves the resolution
/// slot and capacity for a possible confirmed request (1.1).
#[derive(Clone, Debug)]
pub struct SpecLookup<const LANES: usize = 3> {
    slots: [Option<Capture>; LANES],
    next_generation: [u32; LANES],
}

impl<const LANES: usize> Default for SpecLookup<LANES> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const LANES: usize> SpecLookup<LANES> {
    pub fn new() -> Self {
        SpecLookup {
            slots: [None; LANES],
            next_generation: [0; LANES],
        }
    }
    pub fn reset(&mut self) {
        self.slots = [None; LANES];
        self.next_generation = [0; LANES];
    }
    pub fn lane_busy(&self, lane: usize) -> bool {
        lane < LANES && self.slots[lane].is_some()
    }

    /// C1 offer. `Ok(None)` = no capture (ineligible, uncached,
    /// or lane capacity): L1D sends an ordinary request only if
    /// the demand needs PL2 (3.1). Refusal creates no obligation.
    pub fn offer(
        &mut self,
        cycle: u64,
        lane: usize,
        req: LookupReq,
        predicted_way: Option<usize>,
    ) -> Result<Option<LookupId>, ChiError> {
        if lane >= LANES {
            return Err(ChiError::BadLane);
        }
        if !req.eligible || req.memory_type != MEM_TYPE_CACHEABLE {
            return Ok(None);
        }
        if self.slots[lane].is_some() {
            return Ok(None);
        }
        let generation = self.next_generation[lane];
        self.next_generation[lane] = generation.wrapping_add(1);
        let id = LookupId {
            lane,
            accept_cycle: cycle,
            generation,
        };
        self.slots[lane] = Some(Capture {
            id,
            req,
            grant: GrantState::NotTried,
            live_result: false,
            hit_way: None,
            predicted_way,
            revoked: false,
        });
        Ok(Some(id))
    }

    fn slot_mut(&mut self, id: LookupId) -> Result<&mut Capture, ChiError> {
        if id.lane >= LANES {
            return Err(ChiError::UnknownLookup);
        }
        match &mut self.slots[id.lane] {
            Some(c) if c.id == id => Ok(c),
            _ => Err(ChiError::UnknownLookup),
        }
    }

    /// First bank grant at C2 (offer+1); on failure the lane may
    /// retry once, arbitrated at C2 for a C3 read (3.1). The slot
    /// retains identity through C3 even when both grants fail.
    pub fn record_grant(
        &mut self,
        cycle: u64,
        id: LookupId,
        granted: bool,
        is_retry: bool,
    ) -> Result<(), ChiError> {
        let c = self.slot_mut(id)?;
        if cycle != id.accept_cycle + (C_GRANT - C_OFFER) {
            return Err(ChiError::GrantTiming);
        }
        c.grant = match (c.grant, is_retry, granted) {
            (GrantState::NotTried, false, true) => GrantState::Granted,
            (GrantState::NotTried, false, false) => GrantState::FailedOnce,
            (GrantState::FailedOnce, true, true) => GrantState::RetryGranted,
            (GrantState::FailedOnce, true, false) => GrantState::RetryFailed,
            _ => return Err(ChiError::DuplicateGrant),
        };
        Ok(())
    }

    /// Deliver the tag-compare result. Only a granted, unrevoked
    /// capture can hold live results; a late result after resolve
    /// finds no slot and is discarded by identity check (3.1).
    pub fn deliver_result(&mut self, id: LookupId, hit_way: Option<usize>) -> Result<(), ChiError> {
        let c = self.slot_mut(id)?;
        if c.revoked || !matches!(c.grant, GrantState::Granted | GrantState::RetryGranted) {
            return Err(ChiError::NoLiveResult);
        }
        c.live_result = true;
        c.hit_way = hit_way;
        Ok(())
    }

    /// Snoop race (5.4): revoke the provisional match, preserve
    /// the resolution slot.
    pub fn revoke(&mut self, id: LookupId) -> Result<(), ChiError> {
        let c = self.slot_mut(id)?;
        c.revoked = true;
        c.live_result = false;
        c.hit_way = None;
        Ok(())
    }

    /// Revoke every live capture for a line key (snoop order).
    /// Returns how many provisional matches were revoked.
    pub fn revoke_key(&mut self, key: LineKey) -> usize {
        let mut n = 0;
        for s in self.slots.iter_mut().flatten() {
            if LineKey::from_pa(s.req.space, s.req.phys_addr) == key && !s.revoked {
                s.revoked = true;
                s.live_result = false;
                s.hit_way = None;
                n += 1;
            }
        }
        n
    }

    /// C3 fixed resolution slot (offer+2). Keep converts the
    /// capture to a demand; cancel releases it with no result.
    /// A kill after keep is the consumer's business: the accepted
    /// demand still completes (3.1).
    pub fn resolve(
        &mut self,
        cycle: u64,
        id: LookupId,
        keep: bool,
    ) -> Result<ResolveOutcome, ChiError> {
        if id.lane >= LANES {
            return Err(ChiError::UnknownLookup);
        }
        let c = match self.slots[id.lane] {
            Some(c) if c.id == id => c,
            _ => return Err(ChiError::UnknownLookup),
        };
        if cycle != id.accept_cycle + (C_RESOLVE - C_OFFER) {
            return Err(ChiError::ResolveTiming);
        }
        self.slots[id.lane] = None;
        if !keep {
            return Ok(ResolveOutcome::Cancelled { id });
        }
        if c.live_result && !c.revoked {
            let prediction_correct = match (c.predicted_way, c.hit_way) {
                (Some(p), Some(h)) => p == h,
                _ => false,
            };
            Ok(ResolveOutcome::KeepVerified {
                id,
                req: c.req,
                hit_way: c.hit_way,
                predicted_way: c.predicted_way,
                prediction_correct,
            })
        } else {
            Ok(ResolveOutcome::KeepConfirmed { id, req: c.req })
        }
    }
}

/// Return hint (4.2): requires a verified hit, a reserved return
/// path and sufficient lead. Uncached, unresolved prediction or
/// unreserved result supplies no hint. A hint never completes a
/// load or releases its identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReturnHint {
    pub idx: usize,
    pub is_frag1: bool,
    pub expected_edge: u64,
}

pub fn return_hint(
    verified_hit: bool,
    reserved_path: bool,
    sufficient_lead: bool,
    idx: usize,
    is_frag1: bool,
    expected_edge: u64,
) -> Option<ReturnHint> {
    if verified_hit && reserved_path && sufficient_lead {
        Some(ReturnHint {
            idx,
            is_frag1,
            expected_edge,
        })
    } else {
        None
    }
}

// ------------------------------------------------------- arbitration (2.2)

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkClass {
    SnoopResponse,
    ProtectedRetry,
    UrgentDrain,
    CompulsoryCapture,
    ConfirmedDemand,
    InstructionFetch,
    Mmu,
    OrdinaryDrain,
    Fill,
    Maintenance,
    SpeculativeRetry,
    SpeculativeLookup,
    Prefetch,
    PredictorUpdate,
}

/// Priority rank at a contested resource (2.2 table); lower wins.
/// After AgeLimit eligible losses compulsory work enters rank 2.
/// Speculative retry precedes a new speculative lookup within
/// rank 4 (encoded as 40/41 so ordering is total).
pub fn work_rank(class: WorkClass, eligible_losses: usize, compulsory: bool) -> u8 {
    if compulsory && eligible_losses >= PRODUCTION_PROFILE.age_limit {
        return 2;
    }
    match class {
        WorkClass::SnoopResponse => 1,
        WorkClass::ProtectedRetry | WorkClass::UrgentDrain | WorkClass::CompulsoryCapture => 2,
        WorkClass::ConfirmedDemand
        | WorkClass::InstructionFetch
        | WorkClass::Mmu
        | WorkClass::OrdinaryDrain
        | WorkClass::Fill
        | WorkClass::Maintenance => 3,
        WorkClass::SpeculativeRetry => 40,
        WorkClass::SpeculativeLookup => 41,
        WorkClass::Prefetch | WorkClass::PredictorUpdate => 5,
    }
}

// ---------------------------------------------------- request selection (5.1)

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub enum ChiReqOp {
    ReadClean,
    ReadUnique,
    CleanUnique,
    MakeUnique,
    WriteCleanFull,
    WriteBackFull,
    Evict,
    CleanShared,
    CleanInvalid,
    MakeInvalid,
    ReadNoSnp,
    WriteNoSnpFull,
    WriteNoSnpPtl,
    PCrdReturn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intent {
    Read,
    PartialWrite,
    UpgradeShared,
    FullOverwrite,
    RetainDirtyAfterClean,
    RemoveDirty,
    RemoveClean,
    MaintClean,
    MaintFlush,
    /// Destructive invalidation permission explicitly supplied.
    MaintInvalDestructive,
    /// No destructive permission: flush semantics (3.8).
    MaintInval,
}

/// Intent + current state -> CHI request (5.1 table, 3.8).
/// `None` = no external request needed/legal from this state
/// (e.g. read hit, silent clean removal when permitted is the
/// caller's policy choice via `silent_clean_removal`).
/// Selection is rechecked at issue: a snoop that changes the
/// source state forces a new selection (5.1).
pub fn select_request(
    intent: Intent,
    state: CohState,
    silent_clean_removal: bool,
) -> Option<ChiReqOp> {
    use CohState::*;
    match (intent, state) {
        (Intent::Read, Invalid) => Some(ChiReqOp::ReadClean),
        (Intent::Read, _) => None,
        (Intent::PartialWrite, Invalid) => Some(ChiReqOp::ReadUnique),
        (Intent::PartialWrite, SharedClean) | (Intent::PartialWrite, SharedDirty) => {
            Some(ChiReqOp::CleanUnique)
        }
        (Intent::PartialWrite, _) => None, // Unique: local write
        (Intent::UpgradeShared, SharedClean) | (Intent::UpgradeShared, SharedDirty) => {
            Some(ChiReqOp::CleanUnique)
        }
        (Intent::UpgradeShared, Invalid) => Some(ChiReqOp::ReadUnique),
        (Intent::UpgradeShared, _) => None,
        (Intent::FullOverwrite, UniqueClean) | (Intent::FullOverwrite, UniqueDirty) => None,
        (Intent::FullOverwrite, _) => Some(ChiReqOp::MakeUnique),
        (Intent::RetainDirtyAfterClean, UniqueDirty)
        | (Intent::RetainDirtyAfterClean, SharedDirty) => Some(ChiReqOp::WriteCleanFull),
        (Intent::RetainDirtyAfterClean, _) => None,
        (Intent::RemoveDirty, UniqueDirty) | (Intent::RemoveDirty, SharedDirty) => {
            Some(ChiReqOp::WriteBackFull)
        }
        (Intent::RemoveDirty, _) => None,
        (Intent::RemoveClean, SharedClean) | (Intent::RemoveClean, UniqueClean) => {
            if silent_clean_removal {
                None
            } else {
                Some(ChiReqOp::Evict)
            }
        }
        (Intent::RemoveClean, _) => None,
        // Maintenance: an absent private copy does not suppress a
        // required external request (3.8).
        (Intent::MaintClean, _) => Some(ChiReqOp::CleanShared),
        (Intent::MaintFlush, _) => Some(ChiReqOp::CleanInvalid),
        (Intent::MaintInval, _) => Some(ChiReqOp::CleanInvalid),
        (Intent::MaintInvalDestructive, _) => Some(ChiReqOp::MakeInvalid),
    }
}

/// Final permission comes from the returned state and dirty
/// transfer indication, never from the request opcode (5.1).
/// Returns (can_read, can_write, dirty_obligation).
pub fn final_permission(returned: CohState, dirty_transfer: bool) -> (bool, bool, bool) {
    (
        returned.permits_read(),
        returned.permits_write(),
        returned.is_dirty() || dirty_transfer,
    )
}

// ------------------------------------------- inclusive presence directory (I4)

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirEntry {
    pub valid: bool,
    pub key: LineKey,
    pub state: CohState,
    pub pres_i: bool,
    pub pres_d: bool,
    /// Back-invalidation in progress: blocks new copies and
    /// revokes older fills for the key (2.4).
    pub blocked: bool,
    pub pend_i: bool,
    pub pend_d: bool,
    pub generation: u32,
}

pub const DIR_ENTRY_EMPTY: DirEntry = DirEntry {
    valid: false,
    key: LineKey {
        space: 0,
        line_addr: 0,
    },
    state: CohState::Invalid,
    pres_i: false,
    pres_d: false,
    blocked: false,
    pend_i: false,
    pend_d: false,
    generation: 0,
};

impl DirEntry {
    pub fn presence(&self, which: L1Kind) -> bool {
        match which {
            L1Kind::Instruction => self.pres_i,
            L1Kind::Data => self.pres_d,
        }
    }
    pub fn any_presence(&self) -> bool {
        self.pres_i || self.pres_d
    }
}

/// Victim ranking (3.3): invalid first, then clean without L1
/// copies, then other ways without L1 copies, then the rest.
/// Shared by the directory and the `PL2CacheCL` install hook.
/// Returns rank 0..=4 (clean/dirty split inside the last group).
pub fn victim_rank(valid: bool, dirty: bool, any_presence: bool) -> usize {
    match (valid, dirty, any_presence) {
        (false, _, _) => 0,
        (true, false, false) => 1,
        (true, true, false) => 2,
        (true, false, true) => 3,
        (true, true, true) => 4,
    }
}

/// Plan for withdrawing a victim / back-invalidating a line:
/// which L1s must acknowledge before release (2.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BackInvPlan {
    pub key: LineKey,
    pub to_i: bool,
    pub to_d: bool,
    pub victim_dirty: bool,
    pub generation: u32,
}

/// Inclusive presence directory. Presence means "the L1 can hold
/// a copy": set before the L1 can accept a line (including a
/// speculative or stalled fill), cleared only after proof of
/// absence; silent L1 replacement leaves the bit set (2.4).
#[derive(Clone, Debug)]
pub struct InclusiveDir<const SETS: usize = 2048, const WAYS: usize = 8> {
    entries: [[DirEntry; WAYS]; SETS],
    repl_ptr: [usize; SETS],
}

impl<const SETS: usize, const WAYS: usize> Default for InclusiveDir<SETS, WAYS> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const SETS: usize, const WAYS: usize> InclusiveDir<SETS, WAYS> {
    pub fn new() -> Self {
        assert!(SETS.is_power_of_two() && WAYS >= 1);
        InclusiveDir {
            entries: [[DIR_ENTRY_EMPTY; WAYS]; SETS],
            repl_ptr: [0; SETS],
        }
    }
    pub fn reset(&mut self) {
        // Cold reset clears validity and presence (6.4).
        self.entries = [[DIR_ENTRY_EMPTY; WAYS]; SETS];
        self.repl_ptr = [0; SETS];
    }
    fn set_of(&self, key: LineKey) -> usize {
        (key.line_number() as usize) & (SETS - 1)
    }
    pub fn lookup(&self, key: LineKey) -> Option<DirEntry> {
        let s = self.set_of(key);
        self.entries[s]
            .iter()
            .find(|e| e.valid && e.key == key)
            .copied()
    }
    fn find_mut(&mut self, key: LineKey) -> Option<&mut DirEntry> {
        let s = self.set_of(key);
        self.entries[s].iter_mut().find(|e| e.valid && e.key == key)
    }
    pub fn resident_state(&self, key: LineKey) -> CohState {
        self.lookup(key)
            .map(|e| e.state)
            .unwrap_or(CohState::Invalid)
    }

    /// Install a line in an invalid way, or update the state of a
    /// resident line. If every way is occupied by another key the
    /// caller must withdraw a victim first
    /// (`begin_victim_withdrawal`); install never silently
    /// overwrites a line that may have L1 copies.
    pub fn install(&mut self, key: LineKey, state: CohState) -> Result<(), ChiError> {
        if state == CohState::Invalid {
            return Err(ChiError::IllegalTransition);
        }
        if let Some(e) = self.find_mut(key) {
            if e.blocked {
                return Err(ChiError::BlockedByBackInv);
            }
            e.state = state;
            return Ok(());
        }
        let s = self.set_of(key);
        for w in 0..WAYS {
            if !self.entries[s][w].valid {
                let gen = self.entries[s][w].generation.wrapping_add(1);
                self.entries[s][w] = DirEntry {
                    valid: true,
                    key,
                    state,
                    pres_i: false,
                    pres_d: false,
                    blocked: false,
                    pend_i: false,
                    pend_d: false,
                    generation: gen,
                };
                return Ok(());
            }
        }
        Err(ChiError::NeedVictimWithdrawal)
    }

    /// Choose a victim for `new_key` by presence ranking with a
    /// rotating tie-break (tree-PLRU lives in the array hook;
    /// ranking is the spec-visible part), mark it blocked and
    /// return the withdrawal plan. `Ok(None)` = an invalid way
    /// exists, no withdrawal needed.
    pub fn begin_victim_withdrawal(
        &mut self,
        new_key: LineKey,
    ) -> Result<Option<BackInvPlan>, ChiError> {
        let s = self.set_of(new_key);
        if self.entries[s].iter().any(|e| !e.valid) {
            return Ok(None);
        }
        let mut best_rank = usize::MAX;
        for e in &self.entries[s] {
            let r = victim_rank(e.valid, e.state.is_dirty(), e.any_presence());
            if r < best_rank {
                best_rank = r;
            }
        }
        // Rotating scan for the first best-rank way.
        let start = self.repl_ptr[s] % WAYS;
        let mut chosen = start;
        for k in 0..WAYS {
            let w = (start + k) % WAYS;
            let e = &self.entries[s][w];
            if victim_rank(e.valid, e.state.is_dirty(), e.any_presence()) == best_rank && !e.blocked
            {
                chosen = w;
                break;
            }
        }
        self.repl_ptr[s] = chosen.wrapping_add(1);
        let e = &mut self.entries[s][chosen];
        if e.blocked {
            return Err(ChiError::BlockedByBackInv);
        }
        e.blocked = true;
        e.pend_i = e.pres_i;
        e.pend_d = e.pres_d;
        Ok(Some(BackInvPlan {
            key: e.key,
            to_i: e.pres_i,
            to_d: e.pres_d,
            victim_dirty: e.state.is_dirty(),
            generation: e.generation,
        }))
    }

    /// Begin back-invalidation of a resident line (snoop,
    /// maintenance, replacement): blocks new copies, revokes
    /// older fills, waits for acknowledgments before release.
    pub fn begin_backinv(&mut self, key: LineKey) -> Result<BackInvPlan, ChiError> {
        let e = self.find_mut(key).ok_or(ChiError::NotResident)?;
        if e.blocked {
            return Err(ChiError::BlockedByBackInv);
        }
        e.blocked = true;
        e.pend_i = e.pres_i;
        e.pend_d = e.pres_d;
        Ok(BackInvPlan {
            key,
            to_i: e.pres_i,
            to_d: e.pres_d,
            victim_dirty: e.state.is_dirty(),
            generation: e.generation,
        })
    }

    /// L1 acknowledgment: proof of absence across residents,
    /// staged fills and transfers for that L1 (2.4). Clears the
    /// presence bit and the pending flag. Duplicate ack is an
    /// error so exactly-once checks can fire.
    pub fn ack_backinv(&mut self, key: LineKey, which: L1Kind) -> Result<(), ChiError> {
        let e = self.find_mut(key).ok_or(ChiError::NotResident)?;
        match which {
            L1Kind::Instruction => {
                if !e.pend_i {
                    return Err(ChiError::DuplicateAck);
                }
                e.pend_i = false;
                e.pres_i = false;
            }
            L1Kind::Data => {
                if !e.pend_d {
                    return Err(ChiError::DuplicateAck);
                }
                e.pend_d = false;
                e.pres_d = false;
            }
        }
        Ok(())
    }

    /// Waive one side of a selective back-invalidation (e.g. a
    /// downgrade withdraws the D copy while a clean shared I
    /// copy may stay): clears the pending flag without clearing
    /// presence, which remains conservative (2.4).
    pub fn waive_backinv(&mut self, key: LineKey, which: L1Kind) -> Result<(), ChiError> {
        let e = self.find_mut(key).ok_or(ChiError::NotResident)?;
        match which {
            L1Kind::Instruction => e.pend_i = false,
            L1Kind::Data => e.pend_d = false,
        }
        Ok(())
    }

    pub fn backinv_complete(&self, key: LineKey) -> bool {
        match self.lookup(key) {
            Some(e) => e.blocked && !e.pend_i && !e.pend_d,
            None => false,
        }
    }

    /// Release a covered line after back-invalidation: final
    /// state Invalid removes the entry, otherwise the line stays
    /// resident (downgrade) and unblocks. A dirty line being
    /// removed needs a guaranteed sink first (3.4): pass
    /// `dirty_sink_secured` only when copyback/transfer storage
    /// owns the dirty bytes.
    pub fn release_line(
        &mut self,
        key: LineKey,
        final_state: CohState,
        dirty_sink_secured: bool,
    ) -> Result<DirEntry, ChiError> {
        let e = self.find_mut(key).ok_or(ChiError::NotResident)?;
        if e.blocked && (e.pend_i || e.pend_d) {
            return Err(ChiError::BackInvIncomplete);
        }
        if final_state == CohState::Invalid && e.state.is_dirty() && !dirty_sink_secured {
            return Err(ChiError::DirtySinkRequired);
        }
        let old = *e;
        if final_state == CohState::Invalid {
            e.valid = false;
            e.state = CohState::Invalid;
            e.pres_i = false;
            e.pres_d = false;
        } else {
            e.state = final_state;
        }
        e.blocked = false;
        e.pend_i = false;
        e.pend_d = false;
        Ok(old)
    }

    /// Set presence before the L1 can accept the line (2.4),
    /// including speculative/stalled fills. A demand for a line
    /// without PL2 coverage cannot allocate an L1 copy; a blocked
    /// line accepts no new copies.
    pub fn mark_fill(&mut self, key: LineKey, which: L1Kind) -> Result<(), ChiError> {
        let e = self.find_mut(key).ok_or(ChiError::NotResident)?;
        if e.blocked {
            return Err(ChiError::BlockedByBackInv);
        }
        match which {
            L1Kind::Instruction => e.pres_i = true,
            L1Kind::Data => e.pres_d = true,
        }
        Ok(())
    }

    /// Proof-of-absence clear outside a back-invalidation (e.g.
    /// L1 departure notification). This is the only non-ack clear
    /// path; silent replacement must not call it (2.4).
    pub fn clear_presence_proven(&mut self, key: LineKey, which: L1Kind) -> Result<(), ChiError> {
        let e = self.find_mut(key).ok_or(ChiError::NotResident)?;
        match which {
            L1Kind::Instruction => e.pres_i = false,
            L1Kind::Data => e.pres_d = false,
        }
        Ok(())
    }

    /// Local state change (upgrade granted, clean completed,
    /// store made dirty). Blocked lines cannot change state
    /// under a back-invalidation.
    pub fn set_state(&mut self, key: LineKey, state: CohState) -> Result<(), ChiError> {
        let e = self.find_mut(key).ok_or(ChiError::NotResident)?;
        if e.blocked {
            return Err(ChiError::BlockedByBackInv);
        }
        if state == CohState::Invalid {
            return Err(ChiError::IllegalTransition);
        }
        e.state = state;
        Ok(())
    }
}

// ------------------------------------------------------------- snoops (5.3)

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub enum SnoopOp {
    Query,
    Once,
    Shared,
    Clean,
    NotSharedDirty,
    CleanShared,
    Unique,
    CleanInvalid,
    UniqueStash,
    PreferUnique,
    MakeInvalid,
    MakeInvalidStash,
    StashUnique,
    StashShared,
}

impl SnoopOp {
    /// Invalidation family: exactly one LSQ release event per
    /// external invalidation, including an absent line (5.4).
    pub fn is_invalidation(&self) -> bool {
        matches!(
            self,
            SnoopOp::Unique
                | SnoopOp::CleanInvalid
                | SnoopOp::UniqueStash
                | SnoopOp::MakeInvalid
                | SnoopOp::MakeInvalidStash
        )
    }
    pub fn removes_unique(&self) -> bool {
        matches!(
            self,
            SnoopOp::Shared | SnoopOp::Clean | SnoopOp::NotSharedDirty | SnoopOp::PreferUnique
        ) || self.is_invalidation()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnoopReq {
    pub src_node: u16,
    pub snoop_txn: u16,
    pub op: SnoopOp,
    pub key: LineKey,
    pub ret_to_src: bool,
    /// Forward target (node, txn) for forward variants.
    pub fwd: Option<(u16, u16)>,
    /// SnpPreferUnique: true means the Unique action is
    /// permitted/preferred by the requester; PL2 still makes
    /// the final Shared/Unique choice at the decision point
    /// from L1 presence and live local write activity (an
    /// active local copy, incl. an exclusive sequence whose
    /// line is L1-resident, takes the Shared action). False
    /// forces the Shared action and is always legal.
    pub prefer_unique_grant: bool,
    /// CHI DoNotGoToSD: a Shared-action outcome must not
    /// retain SharedDirty; dirty responsibility transfers
    /// and the retained state is SharedClean (5.1/5.3).
    pub do_not_go_to_sd: bool,
    /// A prerequisite L1D drain for this line is still
    /// unaccepted: drain precedence defers snoop acceptance
    /// (5.4). A simultaneous matching drain has precedence at
    /// the local invalidation handshake.
    pub prerequisite_drain_pending: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub enum SnoopRespKind {
    NoData,
    DataToSrc,
    DataForward,
    /// Stash data pull declined; state preserved (5.3).
    Declined,
}

/// Decision for one snoop, derived before any state change.
/// Final response encodings belong to the RN-F adapter; this is
/// the state/data/dirty outcome the CHI snoopee tables require.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnoopPlan {
    pub slot: usize,
    pub op: SnoopOp,
    pub key: LineKey,
    pub resident_state: CohState,
    pub final_state: CohState,
    pub resp: SnoopRespKind,
    pub dirty_transfer: bool,
    pub backinv_i: bool,
    pub backinv_d: bool,
    /// Exactly-one release event owed to the LSQ (5.4).
    pub release_event: bool,
}

#[derive(Clone, Copy, Debug)]
struct SnoopSlot {
    valid: bool,
    req: SnoopReq,
    plan: SnoopPlan,
    ack_i: bool,
    ack_d: bool,
    event_acked: bool,
    /// Order sequence at acceptance; a CAS completion with a
    /// smaller sequence precedes this snoop (3.6).
    begin_seq: u64,
    /// Snapshot of the latest completed PTE CAS write for this
    /// key at acceptance: (byte offset, new PTE). Data selection
    /// patches a stale supplied word with it, so a completed
    /// write precedes later snoop data (3.6).
    cas_patch: Option<(u64, u64)>,
}

const SNOOP_SLOT_EMPTY: SnoopSlot = SnoopSlot {
    valid: false,
    req: SnoopReq {
        src_node: 0,
        snoop_txn: 0,
        op: SnoopOp::Query,
        key: LineKey {
            space: 0,
            line_addr: 0,
        },
        ret_to_src: false,
        fwd: None,
        prefer_unique_grant: false,
        do_not_go_to_sd: false,
        prerequisite_drain_pending: false,
    },
    plan: SnoopPlan {
        slot: 0,
        op: SnoopOp::Query,
        key: LineKey {
            space: 0,
            line_addr: 0,
        },
        resident_state: CohState::Invalid,
        final_state: CohState::Invalid,
        resp: SnoopRespKind::NoData,
        dirty_transfer: false,
        backinv_i: false,
        backinv_d: false,
        release_event: false,
    },
    ack_i: false,
    ack_d: false,
    event_acked: false,
    begin_seq: 0,
    cas_patch: None,
};

/// Pure snoop decision (5.3 table) given resident state and
/// presence. Back-invalidation targets are conservative: any
/// L1 copy that could hold a state the final state forbids is
/// withdrawn (D copies on downgrade/invalidate, I copies on
/// invalidate; clean shared I copies may stay). Lives in a
/// `#[cl_pure]` module so the integrated PL2 engine can reuse
/// the table rather than duplicating it.
#[ratchet::cl_pure]
pub mod pure {
    use super::{CohState, SnoopOp, SnoopRespKind};

    fn is_dirty(state: CohState) -> bool {
        match state {
            CohState::SharedDirty | CohState::UniqueDirty => true,
            _ => false,
        }
    }
    fn is_unique(state: CohState) -> bool {
        match state {
            CohState::UniqueClean | CohState::UniqueDirty => true,
            _ => false,
        }
    }
    fn clean_counterpart(state: CohState) -> CohState {
        match state {
            CohState::UniqueDirty => CohState::UniqueClean,
            CohState::SharedDirty => CohState::SharedClean,
            s => s,
        }
    }
    fn shared_counterpart(state: CohState) -> CohState {
        match state {
            CohState::UniqueDirty => CohState::SharedDirty,
            CohState::UniqueClean => CohState::SharedClean,
            s => s,
        }
    }
    fn data_resp(want: bool, valid: bool, has_fwd: bool) -> SnoopRespKind {
        if !want || !valid {
            SnoopRespKind::NoData
        } else if has_fwd {
            SnoopRespKind::DataForward
        } else {
            SnoopRespKind::DataToSrc
        }
    }

    pub fn snoop_decision(
        op: SnoopOp,
        state: CohState,
        pres_i: bool,
        pres_d: bool,
        ret_to_src: bool,
        has_fwd: bool,
        prefer_unique_grant: bool,
        do_not_go_to_sd: bool,
    ) -> (CohState, SnoopRespKind, bool, bool, bool, bool) {
        let valid = state != CohState::Invalid;
        let dirty = is_dirty(state);
        // (final, resp, dirty_transfer, backinv_i, backinv_d, event)
        let (fin, resp, dt, bi, bd, event) = match op {
            SnoopOp::Query => (state, SnoopRespKind::NoData, false, false, false, false),
            SnoopOp::StashUnique | SnoopOp::StashShared => {
                (state, SnoopRespKind::Declined, false, false, false, false)
            }
            SnoopOp::Once => {
                // Supply current data, retain a permitted clean state;
                // dirty responsibility transfers with the data.
                let fin = clean_counterpart(state);
                (fin, data_resp(true, valid, has_fwd), dirty, false, pres_d && dirty, false)
            }
            SnoopOp::Shared | SnoopOp::Clean | SnoopOp::NotSharedDirty => {
                let fin = if valid {
                    shared_counterpart(state)
                } else {
                    CohState::Invalid
                };
                // NotSharedDirty also discharges dirty responsibility.
                let (fin, dt) = if op == SnoopOp::NotSharedDirty && dirty {
                    (clean_counterpart(fin), true)
                } else {
                    (fin, false)
                };
                let want_data = is_unique(state) || dirty;
                (
                    fin,
                    data_resp(want_data && (ret_to_src || has_fwd || dirty), valid, has_fwd),
                    dt,
                    false,
                    pres_d && is_unique(state),
                    pres_d && is_unique(state),
                )
            }
            SnoopOp::CleanShared => {
                let fin = if valid { CohState::SharedClean } else { CohState::Invalid };
                (fin, data_resp(dirty, valid, has_fwd), dirty, false, pres_d && dirty, false)
            }
            // SnpPreferUnique policy (5.3): the Unique action
            // is taken only when permitted (`prefer_unique_grant`)
            // and no L1 copy is present; presence means active
            // local use (incl. an exclusive sequence on an
            // L1-resident line), protected by the Shared
            // action. Callers additionally clear the grant for
            // a live held write/permission upgrade. An absent
            // line takes the Unique-action form (Invalid, no
            // data, release event).
            SnoopOp::PreferUnique if !prefer_unique_grant || pres_i || pres_d => snoop_decision(
                SnoopOp::Shared,
                state,
                pres_i,
                pres_d,
                ret_to_src,
                has_fwd,
                false,
                do_not_go_to_sd,
            ),
            SnoopOp::Unique
            | SnoopOp::CleanInvalid
            | SnoopOp::UniqueStash
            | SnoopOp::PreferUnique => {
                (CohState::Invalid, data_resp(true, valid, has_fwd), dirty, pres_i, pres_d, true)
            }
            SnoopOp::MakeInvalid | SnoopOp::MakeInvalidStash => (
                CohState::Invalid,
                SnoopRespKind::NoData,
                false, // dirty copy discarded without data
                pres_i,
                pres_d,
                true,
            ),
        };
        // DoNotGoToSD suppression (CHI-E.b snoopee tables via
        // spec 5.1/5.3): a Shared-action outcome that would
        // retain SharedDirty instead discharges the dirty
        // obligation with the data and retains SharedClean.
        // The dirty data obligation stands even when clean
        // data could be suppressed (RetToSrc=0, no forward):
        // responsibility cannot transfer without the bytes.
        // Query and stash-decline change no state and are not
        // suppressed. A retained clean D copy may stay; the
        // dirty-era D copy is withdrawn as in CleanShared.
        if do_not_go_to_sd
            && fin == CohState::SharedDirty
            && (op == SnoopOp::Shared
                || op == SnoopOp::Clean
                || op == SnoopOp::PreferUnique)
        {
            (
                CohState::SharedClean,
                data_resp(true, valid, has_fwd),
                true,
                bi,
                bd || pres_d,
                event,
            )
        } else {
            (fin, resp, dt, bi, bd, event)
        }
    }
}

pub use self::pure::snoop_decision;

/// Race rule at snoop order (5.4 table).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveOp {
    UnresolvedLookup,
    ReadBeforePermission,
    ReturnWithPermission,
    Upgrade,
    DirtyCleanOrEviction,
    DeferredLocalWrite,
    PteUpdate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RaceAction {
    RevokeProvisionalMatch,
    RespondBeforeAcquisition,
    IncludeTransientReplayDemand,
    RecheckNeverModifyLostCopy,
    SingleAuthoritativeVersion,
    RetainBytesExcludeFromSnoop,
    AtomicPointRule,
}

pub fn snoop_race_action(live: LiveOp) -> RaceAction {
    match live {
        LiveOp::UnresolvedLookup => RaceAction::RevokeProvisionalMatch,
        LiveOp::ReadBeforePermission => RaceAction::RespondBeforeAcquisition,
        LiveOp::ReturnWithPermission => RaceAction::IncludeTransientReplayDemand,
        LiveOp::Upgrade => RaceAction::RecheckNeverModifyLostCopy,
        LiveOp::DirtyCleanOrEviction => RaceAction::SingleAuthoritativeVersion,
        LiveOp::DeferredLocalWrite => RaceAction::RetainBytesExcludeFromSnoop,
        LiveOp::PteUpdate => RaceAction::AtomicPointRule,
    }
}

// ------------------------------------------------- PTE A/D CAS (3.6, 5.4)
//
// One shared engine, queue depth 2 (PL2 spec 3.6; the datapath
// compare/write lives in PL2CacheCL, this is the coherence seam
// that orders it against snoops). Atomicity contract:
// - While the engine waits for Unique permission (external wait)
//   it holds NO local exclusion: a snoop for the key proceeds and
//   forces a restart (permission re-acquire + fresh compare).
// - Grant takes the short local exclusion. A snoop for the key
//   during exclusion is deferred (CasExcluded, nothing consumed)
//   until the single atomic compare/write step completes; the
//   exclusion is bounded by that one step, so snoop progress
//   cannot deadlock behind an external wait.
// - A completed write precedes any later snoop data selection:
//   begin_snoop snapshots the latest completed CAS word for the
//   key and snoop_pte_word patches a stale supplied word.
// - No CAS completes while a snoop for its key is live: grant is
//   refused under a live snoop, and a snoop that removes Unique
//   permission restart-marks an acquiring CAS.

/// PTE A/D CAS request (3.6). Only A/D bits (0xC0) may change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PteCasReq {
    pub id: usize,
    pub paddr: u64,
    pub expected_pte: u64,
    pub new_pte: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PteCasState {
    /// Waiting for Unique permission; no exclusion held.
    Acquiring,
    /// Unique granted, short local exclusion held; the next
    /// atomic step is the atomic point.
    Excluded,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PteCasOutcome {
    Success {
        new_pte: u64,
    },
    /// success=0, fault=0: walker re-reads the PTE (3.6).
    Mismatch,
    Fault,
    /// A snoop ordered before the atomic point revoked the
    /// permission; re-acquire and compare fresh data.
    Restart,
}

#[derive(Clone, Copy, Debug)]
struct CasSlot {
    valid: bool,
    req: PteCasReq,
    key: LineKey,
    state: PteCasState,
    restart_pending: bool,
    restarts: u64,
    outcome: Option<PteCasOutcome>,
    accept_seq: u64,
}

const CAS_SLOT_EMPTY: CasSlot = CasSlot {
    valid: false,
    req: PteCasReq {
        id: 0,
        paddr: 0,
        expected_pte: 0,
        new_pte: 0,
    },
    key: LineKey {
        space: 0,
        line_addr: 0,
    },
    state: PteCasState::Acquiring,
    restart_pending: false,
    restarts: 0,
    outcome: None,
    accept_seq: 0,
};

#[derive(Clone, Copy, Debug)]
struct CasCompleted {
    valid: bool,
    key: LineKey,
    offset: u64,
    new_pte: u64,
    seq: u64,
}

const CAS_COMPLETED_EMPTY: CasCompleted = CasCompleted {
    valid: false,
    key: LineKey {
        space: 0,
        line_addr: 0,
    },
    offset: 0,
    new_pte: 0,
    seq: 0,
};

// ------------------------------------------------------------------- DVM

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DvmOp {
    TlbInvalidate,
    BranchPredictorInvalidate,
    PhysicalIcacheInvalidate,
    VirtualIcacheInvalidate,
    Sync,
}

#[derive(Clone, Copy, Debug)]
struct DvmSlot {
    valid: bool,
    id: u16,
    op: DvmOp,
    part0: bool,
    part1: bool,
    participants: u32,
    acked: u32,
}

const DVM_SLOT_EMPTY: DvmSlot = DvmSlot {
    valid: false,
    id: 0,
    op: DvmOp::Sync,
    part0: false,
    part1: false,
    participants: 0,
    acked: 0,
};

// ------------------------------------------- outbound CHI transactions (5.2)

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TxnPhase {
    /// Local phase (3.10): SELECT/READY/ACTIVE/SETTLE/REPLAY.
    Select,
    Ready,
    Active,
    Settle,
    Replay,
}

#[derive(Clone, Copy, Debug)]
struct TxnSlot {
    valid: bool,
    txn_id: u16,
    op: ChiReqOp,
    key: LineKey,
    generation: u32,
    phase: TxnPhase,
    is_write: bool,
    expect_data_beats: u8,
    data_beat_mask: u8,
    comp_received: bool,
    comp_state: CohState,
    dirty_transfer: bool,
    dbid: Option<u16>,
    write_data_sent: bool,
    comp_ack_required: bool,
    comp_ack_sent: bool,
    retry_ack: bool,
    pcrd_type: Option<u8>,
    pcrd_granted: bool,
    retried: bool,
    sep_data_pending: bool,
    sep_resp_pending: bool,
}

const TXN_SLOT_EMPTY: TxnSlot = TxnSlot {
    valid: false,
    txn_id: 0,
    op: ChiReqOp::ReadClean,
    key: LineKey {
        space: 0,
        line_addr: 0,
    },
    generation: 0,
    phase: TxnPhase::Select,
    is_write: false,
    expect_data_beats: 0,
    data_beat_mask: 0,
    comp_received: false,
    comp_state: CohState::Invalid,
    dirty_transfer: false,
    dbid: None,
    write_data_sent: false,
    comp_ack_required: false,
    comp_ack_sent: false,
    retry_ack: false,
    pcrd_type: None,
    pcrd_granted: false,
    retried: false,
    sep_data_pending: false,
    sep_resp_pending: false,
};

/// Retry reissue instruction: granted protocol-credit type,
/// AllowRetry=0, attributes preserved by the caller (5.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetryIssue {
    pub txn_id: u16,
    pub pcrd_type: u8,
    pub allow_retry: bool,
}

/// Outbound transaction identity + obligation tracker. Each live
/// request has a unique RN TxnID until CHI permits reuse; a
/// response with no live owner is a protocol error (5.2).
#[derive(Clone, Debug)]
pub struct TxnTracker<const TXNS: usize = 128> {
    slots: [TxnSlot; TXNS],
    next_id: u16,
    next_generation: u32,
}

impl<const TXNS: usize> Default for TxnTracker<TXNS> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const TXNS: usize> TxnTracker<TXNS> {
    pub fn new() -> Self {
        TxnTracker {
            slots: [TXN_SLOT_EMPTY; TXNS],
            next_id: 0,
            next_generation: 0,
        }
    }
    pub fn reset(&mut self) {
        self.slots = [TXN_SLOT_EMPTY; TXNS];
        self.next_id = 0;
    }
    pub fn live_count(&self) -> usize {
        self.slots.iter().filter(|s| s.valid).count()
    }
    fn find(&self, txn_id: u16) -> Option<usize> {
        self.slots
            .iter()
            .position(|s| s.valid && s.txn_id == txn_id)
    }
    fn slot_mut(&mut self, txn_id: u16) -> Result<&mut TxnSlot, ChiError> {
        let i = self.find(txn_id).ok_or(ChiError::UnknownTxn)?;
        Ok(&mut self.slots[i])
    }

    /// Allocate identity + sinks before issue. ID scan skips live
    /// IDs, so reuse cannot alias a live reference (2.3/5.2).
    pub fn allocate(
        &mut self,
        op: ChiReqOp,
        key: LineKey,
        is_write: bool,
        expect_data_beats: u8,
        comp_ack_required: bool,
    ) -> Result<u16, ChiError> {
        let free = self
            .slots
            .iter()
            .position(|s| !s.valid)
            .ok_or(ChiError::TxnTableFull)?;
        let id_mask: u16 = (1u16 << PRODUCTION_PROFILE.txn_id_bits) - 1;
        let mut id = self.next_id & id_mask;
        while self.find(id).is_some() {
            id = id.wrapping_add(1) & id_mask;
        }
        self.next_id = id.wrapping_add(1) & id_mask;
        self.next_generation = self.next_generation.wrapping_add(1);
        self.slots[free] = TxnSlot {
            valid: true,
            txn_id: id,
            op,
            key,
            generation: self.next_generation,
            phase: TxnPhase::Active,
            is_write,
            expect_data_beats,
            comp_ack_required,
            ..TXN_SLOT_EMPTY
        };
        self.slots[free].valid = true;
        self.slots[free].txn_id = id;
        self.slots[free].op = op;
        self.slots[free].key = key;
        self.slots[free].is_write = is_write;
        self.slots[free].expect_data_beats = expect_data_beats;
        self.slots[free].comp_ack_required = comp_ack_required;
        self.slots[free].phase = TxnPhase::Active;
        Ok(id)
    }

    pub fn generation(&self, txn_id: u16) -> Result<u32, ChiError> {
        let i = self.find(txn_id).ok_or(ChiError::UnknownTxn)?;
        Ok(self.slots[i].generation)
    }
    pub fn phase(&self, txn_id: u16) -> Result<TxnPhase, ChiError> {
        let i = self.find(txn_id).ok_or(ChiError::UnknownTxn)?;
        Ok(self.slots[i].phase)
    }
    pub fn set_phase(&mut self, txn_id: u16, phase: TxnPhase) -> Result<(), ChiError> {
        self.slot_mut(txn_id)?.phase = phase;
        Ok(())
    }

    /// RetryAck: retain the logical operation, match credit type.
    pub fn on_retry_ack(&mut self, txn_id: u16, pcrd_type: u8) -> Result<(), ChiError> {
        let s = self.slot_mut(txn_id)?;
        if s.retry_ack {
            return Err(ChiError::ProtocolError);
        }
        s.retry_ack = true;
        if s.pcrd_type.is_none() {
            s.pcrd_type = Some(pcrd_type);
        }
        Ok(())
    }

    /// PCrdGrant: recorded even if it precedes RetryAck; consumed
    /// once on a matching retry or returned (5.2).
    pub fn on_pcrd_grant(&mut self, txn_id: u16, pcrd_type: u8) -> Result<(), ChiError> {
        let s = self.slot_mut(txn_id)?;
        if s.pcrd_granted {
            return Err(ChiError::ProtocolError);
        }
        s.pcrd_granted = true;
        s.pcrd_type = Some(pcrd_type);
        Ok(())
    }

    /// Consume the granted credit on retry (AllowRetry=0). A
    /// second retry needs a new grant; a device operation is
    /// never issued twice logically (5.2/6.3).
    pub fn retry_issue(&mut self, txn_id: u16) -> Result<RetryIssue, ChiError> {
        let s = self.slot_mut(txn_id)?;
        if !s.retry_ack || !s.pcrd_granted {
            return Err(ChiError::NoProtocolCredit);
        }
        let pcrd_type = s.pcrd_type.ok_or(ChiError::NoProtocolCredit)?;
        s.pcrd_granted = false;
        s.retry_ack = false;
        s.retried = true;
        Ok(RetryIssue {
            txn_id,
            pcrd_type,
            allow_retry: false,
        })
    }

    /// Return an unused protocol credit (PCrdReturn).
    pub fn pcrd_return(&mut self, txn_id: u16) -> Result<u8, ChiError> {
        let s = self.slot_mut(txn_id)?;
        if !s.pcrd_granted {
            return Err(ChiError::NoProtocolCredit);
        }
        s.pcrd_granted = false;
        Ok(s.pcrd_type.unwrap_or(0))
    }

    /// DBIDResp / DBIDRespOrd: capture destination + DBID, enable
    /// the data phase. Write data is retained until transfer.
    pub fn on_dbid(&mut self, txn_id: u16, dbid: u16) -> Result<(), ChiError> {
        let s = self.slot_mut(txn_id)?;
        if !s.is_write || s.dbid.is_some() {
            return Err(ChiError::ProtocolError);
        }
        s.dbid = Some(dbid & ((1u16 << PRODUCTION_PROFILE.dbid_bits) - 1));
        Ok(())
    }

    /// CompDBIDResp: completion and buffer identity together.
    pub fn on_comp_dbid(
        &mut self,
        txn_id: u16,
        dbid: u16,
        state: CohState,
        dirty_transfer: bool,
    ) -> Result<(), ChiError> {
        self.on_dbid(txn_id, dbid)?;
        self.on_comp(txn_id, state, dirty_transfer)
    }

    pub fn on_comp(
        &mut self,
        txn_id: u16,
        state: CohState,
        dirty_transfer: bool,
    ) -> Result<(), ChiError> {
        let s = self.slot_mut(txn_id)?;
        if s.comp_received {
            return Err(ChiError::ProtocolError);
        }
        s.comp_received = true;
        s.comp_state = state;
        s.dirty_transfer = dirty_transfer;
        s.sep_resp_pending = false;
        if s.phase == TxnPhase::Active {
            s.phase = TxnPhase::Settle;
        }
        Ok(())
    }

    /// One RXDAT beat (CompData / DataSepResp data). Beat
    /// position tracked by data identity; legal arrival orders
    /// accepted, duplicate beats are protocol errors (3.4).
    pub fn on_data_beat(&mut self, txn_id: u16, beat: u8) -> Result<(), ChiError> {
        let s = self.slot_mut(txn_id)?;
        if beat >= 8 || beat >= s.expect_data_beats.max(1) && s.expect_data_beats == 0 {
            return Err(ChiError::ProtocolError);
        }
        if s.expect_data_beats > 0 && beat >= s.expect_data_beats {
            return Err(ChiError::ProtocolError);
        }
        let bit = 1u8 << beat;
        if s.data_beat_mask & bit != 0 {
            return Err(ChiError::DuplicateBeat);
        }
        s.data_beat_mask |= bit;
        if s.data_complete() {
            s.sep_data_pending = false;
        }
        Ok(())
    }

    /// RespSepData: response obligation separate from data.
    pub fn on_resp_sep_data(
        &mut self,
        txn_id: u16,
        state: CohState,
        dirty_transfer: bool,
    ) -> Result<(), ChiError> {
        {
            let s = self.slot_mut(txn_id)?;
            s.sep_data_pending = true;
        }
        self.on_comp(txn_id, state, dirty_transfer)
    }

    /// DataSepResp header: data arriving, response still owed.
    pub fn on_data_sep_resp(&mut self, txn_id: u16) -> Result<(), ChiError> {
        let s = self.slot_mut(txn_id)?;
        s.sep_resp_pending = true;
        Ok(())
    }

    pub fn send_write_data(&mut self, txn_id: u16) -> Result<u16, ChiError> {
        let s = self.slot_mut(txn_id)?;
        let dbid = s.dbid.ok_or(ChiError::ProtocolError)?;
        if s.write_data_sent {
            return Err(ChiError::ProtocolError);
        }
        s.write_data_sent = true;
        Ok(dbid)
    }

    /// Required CompAck: once, after required responses (5.2).
    pub fn send_comp_ack(&mut self, txn_id: u16) -> Result<(), ChiError> {
        let s = self.slot_mut(txn_id)?;
        if !s.comp_ack_required || s.comp_ack_sent || !s.comp_received || s.sep_data_pending {
            return Err(ChiError::ProtocolError);
        }
        s.comp_ack_sent = true;
        Ok(())
    }

    pub fn comp_state(&self, txn_id: u16) -> Result<(CohState, bool), ChiError> {
        let i = self.find(txn_id).ok_or(ChiError::UnknownTxn)?;
        Ok((self.slots[i].comp_state, self.slots[i].dirty_transfer))
    }

    /// Retire only after every waiter/data/reservation/protocol
    /// obligation is discharged (2.3). An unused protocol credit
    /// blocks retire until returned.
    pub fn retire(&mut self, txn_id: u16) -> Result<(), ChiError> {
        let i = self.find(txn_id).ok_or(ChiError::UnknownTxn)?;
        let s = &self.slots[i];
        let data_ok = s.data_complete();
        let write_ok = !s.is_write || s.write_data_sent;
        let ack_ok = !s.comp_ack_required || s.comp_ack_sent;
        if !s.comp_received
            || !data_ok
            || !write_ok
            || !ack_ok
            || s.pcrd_granted
            || s.sep_data_pending
            || s.sep_resp_pending
        {
            return Err(ChiError::ObligationsPending);
        }
        self.slots[i] = TXN_SLOT_EMPTY;
        Ok(())
    }
}

impl TxnSlot {
    fn data_complete(&self) -> bool {
        if self.expect_data_beats == 0 {
            return true;
        }
        let want: u8 = if self.expect_data_beats >= 8 {
            0xFF
        } else {
            (1u8 << self.expect_data_beats) - 1
        };
        self.data_beat_mask & want == want
    }
}

/// Link credits per TX channel (5.1/5.2). RX intake grants link
/// capacity only for available snoop slots (5.3) -- see
/// `Pl2Chi::snoop_intake_credit`.
#[derive(Clone, Copy, Debug, Default)]
pub struct LinkCredits {
    pub txreq: u8,
    pub txrsp: u8,
    pub txdat: u8,
    cap: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TxChannel {
    Req,
    Rsp,
    Dat,
}

impl LinkCredits {
    pub fn new(cap: u8) -> Self {
        LinkCredits {
            txreq: cap,
            txrsp: cap,
            txdat: cap,
            cap,
        }
    }
    fn slot(&mut self, ch: TxChannel) -> &mut u8 {
        match ch {
            TxChannel::Req => &mut self.txreq,
            TxChannel::Rsp => &mut self.txrsp,
            TxChannel::Dat => &mut self.txdat,
        }
    }
    pub fn consume(&mut self, ch: TxChannel) -> Result<(), ChiError> {
        let s = self.slot(ch);
        if *s == 0 {
            return Err(ChiError::LinkCreditExhausted);
        }
        *s -= 1;
        Ok(())
    }
    pub fn grant(&mut self, ch: TxChannel) {
        let cap = self.cap;
        let s = self.slot(ch);
        *s = (*s + 1).min(cap);
    }
}

// ---------------------------------------------------------- aggregate RN-F

/// PL2 CHI control plane: predictor + capture tracker +
/// inclusive directory + snoop slots + DVM + transaction tracker.
/// Production alias below; tests use reduced geometry (the
/// profile must preserve coherence capacity/ordering even when
/// arrays shrink, ADR-0007).
#[derive(Clone, Debug)]
pub struct Pl2Chi<
    const SETS: usize = 2048,
    const WAYS: usize = 8,
    const TXNS: usize = 128,
    const SNOOPS: usize = 8,
    const LANES: usize = 3,
> {
    pub predictor: WayPredictor<SETS>,
    pub lookup: SpecLookup<LANES>,
    pub dir: InclusiveDir<SETS, WAYS>,
    pub txns: TxnTracker<TXNS>,
    pub link: LinkCredits,
    snoops: [SnoopSlot; SNOOPS],
    dvms: [DvmSlot; 4],
    cas: [CasSlot; 2],
    cas_completed: [CasCompleted; 8],
    cas_completed_next: usize,
    seq: u64,
    pub cas_restarts: u64,
    pub cas_snoops_deferred: u64,
    /// SnpPreferUnique final-action outcomes (5.3 policy).
    pub prefer_unique_unique_action: u64,
    pub prefer_unique_shared_action: u64,
    /// Exactly-once counters for scoreboard/ADR evidence.
    pub release_events_issued: u64,
    pub snoops_completed: u64,
    pub dvms_completed: u64,
}

pub type Pl2ChiProduction = Pl2Chi<2048, 8, 128, 8, 3>;

impl<
        const SETS: usize,
        const WAYS: usize,
        const TXNS: usize,
        const SNOOPS: usize,
        const LANES: usize,
    > Default for Pl2Chi<SETS, WAYS, TXNS, SNOOPS, LANES>
{
    fn default() -> Self {
        Self::new()
    }
}

impl<
        const SETS: usize,
        const WAYS: usize,
        const TXNS: usize,
        const SNOOPS: usize,
        const LANES: usize,
    > Pl2Chi<SETS, WAYS, TXNS, SNOOPS, LANES>
{
    pub fn new() -> Self {
        Pl2Chi {
            predictor: WayPredictor::new(),
            lookup: SpecLookup::new(),
            dir: InclusiveDir::new(),
            txns: TxnTracker::new(),
            link: LinkCredits::new(8),
            snoops: [SNOOP_SLOT_EMPTY; SNOOPS],
            dvms: [DVM_SLOT_EMPTY; 4],
            cas: [CAS_SLOT_EMPTY; 2],
            cas_completed: [CAS_COMPLETED_EMPTY; 8],
            cas_completed_next: 0,
            seq: 0,
            cas_restarts: 0,
            cas_snoops_deferred: 0,
            prefer_unique_unique_action: 0,
            prefer_unique_shared_action: 0,
            release_events_issued: 0,
            snoops_completed: 0,
            dvms_completed: 0,
        }
    }

    /// Cold reset (6.4): validity, identities, presence,
    /// predictions cleared.
    pub fn reset(&mut self) {
        self.predictor.reset();
        self.lookup.reset();
        self.dir.reset();
        self.txns.reset();
        self.snoops = [SNOOP_SLOT_EMPTY; SNOOPS];
        self.dvms = [DVM_SLOT_EMPTY; 4];
        self.cas = [CAS_SLOT_EMPTY; 2];
        self.cas_completed = [CAS_COMPLETED_EMPTY; 8];
        self.cas_completed_next = 0;
    }

    /// RXSNP intake grants link capacity only for available
    /// snoop slots (5.3); no ordinary-miss resource is the sole
    /// path for a compulsory snoop response (section 0).
    pub fn snoop_intake_credit(&self) -> usize {
        self.snoops.iter().filter(|s| !s.valid).count()
    }

    /// Accept a snoop into a slot, decide the outcome, start
    /// back-invalidation and revoke provisional lookup matches.
    /// The key stays under local arbitration through the
    /// coherence decision: the directory entry is blocked until
    /// finalize (5.3).
    pub fn begin_snoop(&mut self, req: SnoopReq) -> Result<SnoopPlan, ChiError> {
        if req.prerequisite_drain_pending {
            return Err(ChiError::DrainPrecedence);
        }
        // 3.6: the CAS atomic point is inside the short local
        // exclusion. Defer the snoop (consume nothing) until the
        // one atomic step completes; it then orders after the
        // write and its data selection sees the new PTE.
        if self
            .cas
            .iter()
            .any(|c| c.valid && c.key == req.key && c.state == PteCasState::Excluded)
        {
            self.cas_snoops_deferred += 1;
            return Err(ChiError::CasExcluded);
        }
        let slot = self
            .snoops
            .iter()
            .position(|s| !s.valid)
            .ok_or(ChiError::SnoopSlotsFull)?;
        let entry = self.dir.lookup(req.key);
        let state = entry.map(|e| e.state).unwrap_or(CohState::Invalid);
        let pres_i = entry.map(|e| e.pres_i).unwrap_or(false);
        let pres_d = entry.map(|e| e.pres_d).unwrap_or(false);
        // A live acquiring CAS is held-write activity: it
        // clears the PreferUnique grant so the Shared action
        // protects it (presence is gated in snoop_decision).
        let prefer_unique_grant = req.prefer_unique_grant
            && !self
                .cas
                .iter()
                .any(|c| c.valid && c.key == req.key && c.state == PteCasState::Acquiring);
        if req.op == SnoopOp::PreferUnique {
            if prefer_unique_grant && !pres_i && !pres_d {
                self.prefer_unique_unique_action += 1;
            } else {
                self.prefer_unique_shared_action += 1;
            }
        }
        let (final_state, resp, dirty_transfer, bi, bd, event) = snoop_decision(
            req.op,
            state,
            pres_i,
            pres_d,
            req.ret_to_src,
            req.fwd.is_some(),
            prefer_unique_grant,
            req.do_not_go_to_sd,
        );
        // Block the line + start back-invalidation when resident
        // and the snoop changes state or withdraws copies.
        // Query/stash-decline leave the line untouched.
        let touches = entry.is_some()
            && (final_state != state || bi || bd)
            && !matches!(
                req.op,
                SnoopOp::Query | SnoopOp::StashUnique | SnoopOp::StashShared
            );
        if touches {
            self.dir.begin_backinv(req.key)?;
            if !bi {
                self.dir.waive_backinv(req.key, L1Kind::Instruction)?;
            }
            if !bd {
                self.dir.waive_backinv(req.key, L1Kind::Data)?;
            }
        }
        self.lookup.revoke_key(req.key);
        // 3.6: a snoop ordered before the atomic point that
        // removes Unique permission (or discards/transfers the
        // line) forces an acquiring CAS to restart. The engine
        // holds no exclusion during its external wait, so this
        // snoop is never blocked by the CAS. Query/stash-decline
        // and SnpOnce retaining Unique do not restart it.
        let loses_unique = entry.is_some()
            && !matches!(final_state, CohState::UniqueClean | CohState::UniqueDirty);
        if loses_unique {
            for c in self.cas.iter_mut() {
                if c.valid && c.key == req.key && c.state == PteCasState::Acquiring {
                    c.restart_pending = true;
                    c.restarts += 1;
                    self.cas_restarts += 1;
                }
            }
        }
        self.seq += 1;
        let begin_seq = self.seq;
        let cas_patch = self
            .cas_completed
            .iter()
            .filter(|c| c.valid && c.key == req.key && c.seq < begin_seq)
            .max_by_key(|c| c.seq)
            .map(|c| (c.offset, c.new_pte));
        let plan = SnoopPlan {
            slot,
            op: req.op,
            key: req.key,
            resident_state: state,
            final_state,
            resp,
            dirty_transfer,
            backinv_i: bi,
            backinv_d: bd,
            release_event: event,
        };
        self.snoops[slot] = SnoopSlot {
            valid: true,
            req,
            plan,
            ack_i: !bi,
            ack_d: !bd,
            event_acked: !event,
            begin_seq,
            cas_patch,
        };
        if event {
            self.release_events_issued += 1;
        }
        Ok(plan)
    }

    /// Source identity of a live snoop slot (5.2: snoop uses
    /// source + snoop transaction identity).
    pub fn snoop_source(&self, slot: usize) -> Result<(u16, u16), ChiError> {
        if slot >= SNOOPS || !self.snoops[slot].valid {
            return Err(ChiError::UnknownSnoop);
        }
        Ok((
            self.snoops[slot].req.src_node,
            self.snoops[slot].req.snoop_txn,
        ))
    }

    fn snoop_slot_mut(&mut self, slot: usize) -> Result<&mut SnoopSlot, ChiError> {
        if slot >= SNOOPS || !self.snoops[slot].valid {
            return Err(ChiError::UnknownSnoop);
        }
        Ok(&mut self.snoops[slot])
    }

    pub fn ack_snoop_backinv(&mut self, slot: usize, which: L1Kind) -> Result<(), ChiError> {
        let key = self.snoop_slot_mut(slot)?.plan.key;
        // Directory ack clears presence (proof of absence).
        self.dir.ack_backinv(key, which)?;
        let s = self.snoop_slot_mut(slot)?;
        match which {
            L1Kind::Instruction => {
                if s.ack_i {
                    return Err(ChiError::DuplicateAck);
                }
                s.ack_i = true;
            }
            L1Kind::Data => {
                if s.ack_d {
                    return Err(ChiError::DuplicateAck);
                }
                s.ack_d = true;
            }
        }
        Ok(())
    }

    /// LSQ accepted the exactly-one release event (5.4). PL2
    /// waits for acceptance and all local acks before the final
    /// response; the event path has independent capacity.
    pub fn ack_release_event(&mut self, slot: usize) -> Result<(), ChiError> {
        let s = self.snoop_slot_mut(slot)?;
        if s.event_acked {
            return Err(ChiError::DuplicateAck);
        }
        s.event_acked = true;
        Ok(())
    }

    /// Finalize: requires back-invalidation acks, release-event
    /// acceptance, and secured capacity for every data/dirty
    /// destination before relinquishing the data source (5.3).
    /// Applies the final state to the directory and frees the
    /// slot. MakeInvalid discards dirty bytes by definition, so
    /// it needs no sink; other dirty transfers do.
    pub fn finalize_snoop(
        &mut self,
        slot: usize,
        data_sink_secured: bool,
    ) -> Result<SnoopPlan, ChiError> {
        let s = *self.snoop_slot_mut(slot)?;
        if !s.ack_i || !s.ack_d {
            return Err(ChiError::BackInvIncomplete);
        }
        if !s.event_acked {
            return Err(ChiError::ReleaseEventPending);
        }
        let needs_sink = s.plan.dirty_transfer
            || matches!(
                s.plan.resp,
                SnoopRespKind::DataToSrc | SnoopRespKind::DataForward
            ) && s.plan.resident_state.is_dirty();
        if needs_sink && !data_sink_secured {
            return Err(ChiError::DirtySinkRequired);
        }
        if self.dir.lookup(s.plan.key).is_some()
            && !matches!(
                s.plan.op,
                SnoopOp::Query | SnoopOp::StashUnique | SnoopOp::StashShared
            )
        {
            // release_line enforces ack completeness; dirty sink
            // already checked above (transfer owns the bytes).
            self.dir
                .release_line(s.plan.key, s.plan.final_state, true)?;
        }
        self.snoops[slot] = SNOOP_SLOT_EMPTY;
        self.snoops_completed += 1;
        Ok(s.plan)
    }

    // ------------------------------------------------ PTE A/D CAS (3.6)

    /// Accept a CAS into the depth-2 queue. Unaligned or
    /// non-A/D-changing requests complete immediately as Fault
    /// (no write), matching the PL2CacheCL engine. Acceptance
    /// is the only entry; the walker waits only after it (3.6).
    pub fn cas_submit(&mut self, space: u8, req: PteCasReq) -> Result<usize, ChiError> {
        let slot = self
            .cas
            .iter()
            .position(|c| !c.valid)
            .ok_or(ChiError::CasQueueFull)?;
        self.seq += 1;
        let bad = (req.paddr & 7) != 0 || ((req.new_pte ^ req.expected_pte) & !0xC0u64) != 0;
        self.cas[slot] = CasSlot {
            valid: true,
            req,
            key: LineKey::from_pa(space, req.paddr),
            state: if bad {
                PteCasState::Done
            } else {
                PteCasState::Acquiring
            },
            restart_pending: false,
            restarts: 0,
            outcome: if bad {
                Some(PteCasOutcome::Fault)
            } else {
                None
            },
            accept_seq: self.seq,
        };
        Ok(slot)
    }

    fn cas_head(&self) -> Option<usize> {
        self.cas
            .iter()
            .enumerate()
            .filter(|(_, c)| c.valid && c.state != PteCasState::Done)
            .min_by_key(|(_, c)| c.accept_seq)
            .map(|(i, _)| i)
    }

    pub fn cas_state(&self, slot: usize) -> Result<PteCasState, ChiError> {
        self.cas
            .get(slot)
            .filter(|c| c.valid)
            .map(|c| c.state)
            .ok_or(ChiError::UnknownCas)
    }

    pub fn cas_restart_pending(&self, slot: usize) -> Result<bool, ChiError> {
        self.cas
            .get(slot)
            .filter(|c| c.valid)
            .map(|c| c.restart_pending)
            .ok_or(ChiError::UnknownCas)
    }

    /// Grant Unique permission and take the short local
    /// exclusion. Refused while a snoop for the key is live
    /// (the snoop orders first) or the directory does not hold
    /// the line Unique and unblocked. Only the queue head (one
    /// shared engine) may be granted. A restart-pending CAS is
    /// re-granted only through here, after the snoop finalized.
    pub fn cas_grant_unique(&mut self, slot: usize) -> Result<(), ChiError> {
        let c = *self
            .cas
            .get(slot)
            .filter(|c| c.valid)
            .ok_or(ChiError::UnknownCas)?;
        if c.state != PteCasState::Acquiring {
            return Err(ChiError::IllegalTransition);
        }
        if self.cas_head() != Some(slot) {
            return Err(ChiError::CasNotHead);
        }
        if self.snoops.iter().any(|s| s.valid && s.req.key == c.key) {
            return Err(ChiError::CasSnoopLive);
        }
        let entry = self.dir.lookup(c.key).ok_or(ChiError::CasNoUnique)?;
        if entry.blocked || !matches!(entry.state, CohState::UniqueClean | CohState::UniqueDirty) {
            return Err(ChiError::CasNoUnique);
        }
        self.cas[slot].state = PteCasState::Excluded;
        self.cas[slot].restart_pending = false;
        Ok(())
    }

    /// The atomic point: compare the latest PTE and, on
    /// equality, write new_pte and mark the line UniqueDirty,
    /// as one step inside the exclusion (3.6). The caller merges
    /// the returned word into every authoritative copy in the
    /// same step (PL2CacheCL phase 2b does). Mismatch writes
    /// nothing and returns success=0/fault=0 semantics.
    pub fn cas_atomic_step(
        &mut self,
        slot: usize,
        current_pte: u64,
    ) -> Result<PteCasOutcome, ChiError> {
        let c = *self
            .cas
            .get(slot)
            .filter(|c| c.valid)
            .ok_or(ChiError::UnknownCas)?;
        if c.state != PteCasState::Excluded {
            return Err(ChiError::CasNotExcluded);
        }
        if c.restart_pending {
            // Defensive: grant clears this; never write under a
            // revoked permission.
            self.cas[slot].state = PteCasState::Acquiring;
            return Ok(PteCasOutcome::Restart);
        }
        let outcome = if current_pte != c.req.expected_pte {
            PteCasOutcome::Mismatch
        } else {
            PteCasOutcome::Success {
                new_pte: c.req.new_pte,
            }
        };
        if let PteCasOutcome::Success { new_pte } = outcome {
            self.dir.set_state(c.key, CohState::UniqueDirty)?;
            self.seq += 1;
            let rec = CasCompleted {
                valid: true,
                key: c.key,
                offset: c.req.paddr & 63,
                new_pte,
                seq: self.seq,
            };
            let idx = self.cas_completed_next;
            self.cas_completed[idx] = rec;
            self.cas_completed_next = (idx + 1) % self.cas_completed.len();
        }
        self.cas[slot].state = PteCasState::Done;
        self.cas[slot].outcome = Some(outcome);
        Ok(outcome)
    }

    /// Consume a Done outcome and free the queue slot. The
    /// response is delivered exactly once.
    pub fn cas_retire(&mut self, slot: usize) -> Result<PteCasOutcome, ChiError> {
        let c = *self
            .cas
            .get(slot)
            .filter(|c| c.valid)
            .ok_or(ChiError::UnknownCas)?;
        let outcome = c.outcome.ok_or(ChiError::IllegalTransition)?;
        self.cas[slot] = CAS_SLOT_EMPTY;
        Ok(outcome)
    }

    /// Snoop data selection for the PTE word (3.6): a CAS write
    /// completed before this snoop was accepted precedes the
    /// selection, so a stale supplied word is patched with the
    /// completed new PTE at the same offset.
    pub fn snoop_pte_word(
        &self,
        slot: usize,
        pte_paddr: u64,
        supplied_word: u64,
    ) -> Result<u64, ChiError> {
        let s = self
            .snoops
            .get(slot)
            .filter(|s| s.valid)
            .ok_or(ChiError::UnknownSnoop)?;
        if LineKey::from_pa(s.req.key.space, pte_paddr) != s.req.key {
            return Ok(supplied_word);
        }
        match s.cas_patch {
            Some((offset, new_pte)) if offset == (pte_paddr & 63) => Ok(new_pte),
            _ => Ok(supplied_word),
        }
    }

    // ------------------------------------------------------------ DVM

    /// Route a DVM snoop part to the system maintenance
    /// controller (5.3). Both parts must arrive; completion only
    /// after selected participants finish. No data tag lookup.
    pub fn begin_dvm(
        &mut self,
        id: u16,
        op: DvmOp,
        part: u8,
        participants: u32,
    ) -> Result<(), ChiError> {
        if let Some(s) = self.dvms.iter_mut().find(|s| s.valid && s.id == id) {
            match part {
                0 => s.part0 = true,
                1 => s.part1 = true,
                _ => return Err(ChiError::ProtocolError),
            }
            return Ok(());
        }
        let slot = self
            .dvms
            .iter()
            .position(|s| !s.valid)
            .ok_or(ChiError::SnoopSlotsFull)?;
        self.dvms[slot] = DvmSlot {
            valid: true,
            id,
            op,
            part0: part == 0,
            part1: part == 1,
            participants,
            acked: 0,
        };
        if part > 1 {
            self.dvms[slot] = DVM_SLOT_EMPTY;
            return Err(ChiError::ProtocolError);
        }
        Ok(())
    }

    pub fn ack_dvm_participant(&mut self, id: u16, participant: u32) -> Result<(), ChiError> {
        let s = self
            .dvms
            .iter_mut()
            .find(|s| s.valid && s.id == id)
            .ok_or(ChiError::UnknownDvm)?;
        let bit = 1u32
            .checked_shl(participant)
            .ok_or(ChiError::ProtocolError)?;
        if s.acked & bit != 0 {
            return Err(ChiError::DuplicateAck);
        }
        s.acked |= bit;
        Ok(())
    }

    pub fn complete_dvm(&mut self, id: u16) -> Result<DvmOp, ChiError> {
        let i = self
            .dvms
            .iter()
            .position(|s| s.valid && s.id == id)
            .ok_or(ChiError::UnknownDvm)?;
        let s = self.dvms[i];
        if !s.part0 || !s.part1 || s.acked & s.participants != s.participants {
            return Err(ChiError::DvmIncomplete);
        }
        self.dvms[i] = DVM_SLOT_EMPTY;
        self.dvms_completed += 1;
        Ok(s.op)
    }
}
