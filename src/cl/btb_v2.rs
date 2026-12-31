//! BTBv2: banked partition wrapper over `NUM_BANKS` `BTBBankV2` children,
//! converted from `btb_v2_cl.py`.
//!
//! Per ADR-0050 D1 / #52:
//! - `BTBv2` owns NO storage and exposes NO array-wide `window_req`,
//!   `update_req`, or `fill_req` port — callers route directly to
//!   `banks[pure::bank_of(pc, ...)]` so each bank's `rdy()` is exact.
//! - `flush_req` broadcasts invalidate-all to every bank. `clear_req` routes
//!   a single last-2-byte key to the bank that owns its set.

use crate::cl::btb_bank_v2::{BTBBankV2, ClearBankCheck, ClearBankUse, TargetedClearMatch};
use crate::cl::params::{FT_SIZE, FT_SIZE_SLOTS};
use crate::cl::types::BTBFlushReq;
use ratchet::{bind, cl_component, cl_impl, Caller, ClTrace, CompHandle, Next, Pending, Sim};

#[ratchet::cl_pure]
pub mod pure {
    pub fn global_set_of(pc: u64, ft_size: u64, num_sets: usize) -> usize {
        let aligned = pc & !(ft_size - 1);
        let win = aligned.wrapping_shr(ft_size.trailing_zeros());
        (win as usize) & (num_sets - 1)
    }

    pub fn bank_of(pc: u64, ft_size: u64, num_sets: usize, num_banks: usize) -> usize {
        global_set_of(pc, ft_size, num_sets) & (num_banks - 1)
    }

    pub fn local_of(global_set: usize, num_banks: usize) -> usize {
        global_set.wrapping_shr(num_banks.trailing_zeros())
    }

    pub fn win_tag(pc: u64, ft_size: u64, num_sets: usize, tag_bits: usize) -> u64 {
        let aligned = pc & !(ft_size - 1);
        let win = aligned.wrapping_shr(ft_size.trailing_zeros());
        let mask = if tag_bits >= 64 {
            !0u64
        } else {
            (1u64.wrapping_shl(tag_bits as u32)).wrapping_sub(1)
        };
        win.wrapping_shr(num_sets.trailing_zeros()) & mask
    }
}

#[cl_component]
pub struct BTBv2<
    const NUM_SETS_GLOBAL: usize = 16,
    const BANK_SETS: usize = 16,
    const WAYS: usize = 4,
    const TAG_BITS: usize = 16,
    const FT_SZ: usize = FT_SIZE,
    const SLOTS: usize = FT_SIZE_SLOTS,
    const POOL: usize = { FT_SIZE_SLOTS + 1 },
    const NUM_BANKS: usize = 1,
> {
    #[pending(vis = bypass)]
    pending_flush: Pending<BTBFlushReq>,
    #[pending(vis = bypass)]
    pending_clear: Pending<u64>,

    #[caller]
    pub flush_banks: Vec<Caller<BTBFlushReq, ()>>,
    #[caller]
    clear_banks: Vec<Caller<u64, ()>>,

    /// Child bank handles (construct/bind/testbench routing only — never
    /// touched in action bodies).
    pub banks: Vec<
        CompHandle<
            BTBBankV2<NUM_SETS_GLOBAL, BANK_SETS, WAYS, TAG_BITS, FT_SZ, SLOTS, POOL, NUM_BANKS>,
        >,
    >,
}

impl<
        const NUM_SETS_GLOBAL: usize,
        const BANK_SETS: usize,
        const WAYS: usize,
        const TAG_BITS: usize,
        const FT_SZ: usize,
        const SLOTS: usize,
        const POOL: usize,
        const NUM_BANKS: usize,
    > BTBv2<NUM_SETS_GLOBAL, BANK_SETS, WAYS, TAG_BITS, FT_SZ, SLOTS, POOL, NUM_BANKS>
{
    pub fn build(sim: &mut Sim, name: &str) -> CompHandle<Self> {
        type Bank<
            const NS: usize,
            const BS: usize,
            const W: usize,
            const TB: usize,
            const F: usize,
            const S: usize,
            const P: usize,
            const NB: usize,
        > = BTBBankV2<NS, BS, W, TB, F, S, P, NB>;

        assert!(
            NUM_BANKS.is_power_of_two(),
            "BTBv2: NUM_BANKS={NUM_BANKS} must be a power of 2"
        );
        assert!(
            NUM_SETS_GLOBAL.is_power_of_two(),
            "BTBv2: NUM_SETS_GLOBAL={NUM_SETS_GLOBAL} must be a power of 2"
        );
        assert!(
            NUM_BANKS <= NUM_SETS_GLOBAL,
            "BTBv2: NUM_BANKS={NUM_BANKS} exceeds NUM_SETS_GLOBAL={NUM_SETS_GLOBAL}"
        );
        assert_eq!(
            BANK_SETS * NUM_BANKS,
            NUM_SETS_GLOBAL,
            "BTBv2: BANK_SETS * NUM_BANKS must equal NUM_SETS_GLOBAL"
        );

        let mut banks = Vec::with_capacity(NUM_BANKS);
        for b in 0..NUM_BANKS {
            let h = sim.add_named(
                &format!("{name}.bank{b}"),
                Bank::<NUM_SETS_GLOBAL, BANK_SETS, WAYS, TAG_BITS, FT_SZ, SLOTS, POOL, NUM_BANKS>::construct(b),
            );
            banks.push(h);
        }

        let mut s = Self::cl_new(banks);
        s.flush_banks = (0..NUM_BANKS).map(|_| Caller::unbound()).collect();
        s.clear_banks = (0..NUM_BANKS).map(|_| Caller::unbound()).collect();
        for b in 0..NUM_BANKS {
            bind(
                &mut s.flush_banks[b],
                &s.banks[b],
                Bank::<NUM_SETS_GLOBAL, BANK_SETS, WAYS, TAG_BITS, FT_SZ, SLOTS, POOL, NUM_BANKS>::flush_req_ref(),
            );
            bind(
                &mut s.clear_banks[b],
                &s.banks[b],
                Bank::<NUM_SETS_GLOBAL, BANK_SETS, WAYS, TAG_BITS, FT_SZ, SLOTS, POOL, NUM_BANKS>::clear_req_ref(),
            );
        }
        sim.add_named(name, s)
    }
}

#[derive(Clone, Copy, ClTrace)]
struct PairedClearMatch {
    key: u64,
    l1_way: Option<usize>,
    l2_way: Option<usize>,
}

/// Shared grant for two BTB levels. Prediction, refill, install, and flush
/// stay connected to the bank ports. The pair owns only the clear token.
/// In a two-level composition, route all clear offers to this component.
#[cl_component]
pub struct BTBTargetedClearPair {
    #[pending(vis = bypass)]
    pending_clear: Pending<u64>,
    #[state(default = None)]
    matched: Option<PairedClearMatch>,
    #[next]
    matched_next: Next<Option<PairedClearMatch>>,

    #[caller]
    check_bank: Vec<Caller<ClearBankCheck, bool>>,
    #[caller]
    read_bank: Vec<Caller<u64, Option<usize>>>,
    #[caller]
    write_bank: Vec<Caller<TargetedClearMatch, ()>>,

    ft_size: u64,
    l1_sets: usize,
    l1_banks: usize,
    l2_sets: usize,
    l2_banks: usize,
}

impl BTBTargetedClearPair {
    pub fn build<
        const L1_SETS: usize,
        const L1_BANK_SETS: usize,
        const L1_WAYS: usize,
        const L1_TAG_BITS: usize,
        const L1_BANKS: usize,
        const L2_SETS: usize,
        const L2_BANK_SETS: usize,
        const L2_WAYS: usize,
        const L2_TAG_BITS: usize,
        const L2_BANKS: usize,
        const FT_SZ: usize,
        const SLOTS: usize,
        const POOL: usize,
    >(
        sim: &mut Sim,
        name: &str,
        l1: &[CompHandle<BTBBankV2<
            L1_SETS, L1_BANK_SETS, L1_WAYS, L1_TAG_BITS, FT_SZ, SLOTS, POOL, L1_BANKS,
        >>],
        l2: &[CompHandle<BTBBankV2<
            L2_SETS, L2_BANK_SETS, L2_WAYS, L2_TAG_BITS, FT_SZ, SLOTS, POOL, L2_BANKS,
        >>],
    ) -> CompHandle<Self> {
        assert_eq!(l1.len(), L1_BANKS);
        assert_eq!(l2.len(), L2_BANKS);
        let mut pair = Self::cl_new(FT_SZ as u64, L1_SETS, L1_BANKS, L2_SETS, L2_BANKS);
        for bank in l1 {
            pair.bind_bank(bank);
        }
        for bank in l2 {
            pair.bind_bank(bank);
        }
        sim.add_named(name, pair)
    }

    fn bind_bank<
        const SETS: usize,
        const BANK_SETS: usize,
        const WAYS: usize,
        const TAG_BITS: usize,
        const FT_SZ: usize,
        const SLOTS: usize,
        const POOL: usize,
        const BANKS: usize,
    >(
        &mut self,
        bank: &CompHandle<BTBBankV2<SETS, BANK_SETS, WAYS, TAG_BITS, FT_SZ, SLOTS, POOL, BANKS>>,
    ) {
        type Bank<
            const S: usize, const B: usize, const W: usize, const T: usize,
            const F: usize, const G: usize, const P: usize, const N: usize,
        > = BTBBankV2<S, B, W, T, F, G, P, N>;
        let mut check = Caller::unbound();
        let mut read = Caller::unbound();
        let mut write = Caller::unbound();
        bind(
            &mut check, bank,
            Bank::<SETS, BANK_SETS, WAYS, TAG_BITS, FT_SZ, SLOTS, POOL, BANKS>::check_clear_port_ref(),
        );
        bind(
            &mut read, bank,
            Bank::<SETS, BANK_SETS, WAYS, TAG_BITS, FT_SZ, SLOTS, POOL, BANKS>::paired_clear_read_ref(),
        );
        bind(
            &mut write, bank,
            Bank::<SETS, BANK_SETS, WAYS, TAG_BITS, FT_SZ, SLOTS, POOL, BANKS>::paired_clear_write_ref(),
        );
        self.check_bank.push(check);
        self.read_bank.push(read);
        self.write_bank.push(write);
    }
}

#[cl_impl]
impl BTBTargetedClearPair {
    #[callee(vis = bypass)]
    pub fn clear_req(&mut self, key: u64) {
        self.pending_clear.set(key);
    }

    #[once]
    pub fn up_clear(&mut self) {
        let mut completed = None;
        if let Some(matched) = self.matched {
            let l1 = pure::bank_of(matched.key, self.ft_size, self.l1_sets, self.l1_banks);
            let l2 = self.l1_banks + pure::bank_of(matched.key, self.ft_size, self.l2_sets, self.l2_banks);
            let l1_grant = self.check_bank[l1].call(ClearBankCheck {
                key: matched.key,
                use_port: ClearBankUse::Write { matched: matched.l1_way.is_some() },
            });
            let l2_grant = self.check_bank[l2].call(ClearBankCheck {
                key: matched.key,
                use_port: ClearBankUse::Write { matched: matched.l2_way.is_some() },
            });
            if l1_grant && l2_grant {
                if let Some(way) = matched.l1_way {
                    self.write_bank[l1].call(TargetedClearMatch { key: matched.key, way });
                }
                if let Some(way) = matched.l2_way {
                    self.write_bank[l2].call(TargetedClearMatch { key: matched.key, way });
                }
                completed = Some(matched);
            }
        }

        // The preceding clear can consume the write port while a new one
        // reads. A write to a selected set invalidates that new attempt.
        let mut next_match = None;
        if let Some(key) = self.pending_clear.try_consume() {
            let mut hits_written_set = false;
            if let Some(prior) = completed {
                hits_written_set = (prior.l1_way.is_some()
                    && pure::global_set_of(key, self.ft_size, self.l1_sets)
                        == pure::global_set_of(prior.key, self.ft_size, self.l1_sets))
                    || (prior.l2_way.is_some()
                        && pure::global_set_of(key, self.ft_size, self.l2_sets)
                            == pure::global_set_of(prior.key, self.ft_size, self.l2_sets));
            }
            if !hits_written_set {
                let l1 = pure::bank_of(key, self.ft_size, self.l1_sets, self.l1_banks);
                let l2 = self.l1_banks + pure::bank_of(key, self.ft_size, self.l2_sets, self.l2_banks);
                let check = ClearBankCheck { key, use_port: ClearBankUse::Read };
                let l1_grant = self.check_bank[l1].call(check);
                let l2_grant = self.check_bank[l2].call(check);
                if l1_grant && l2_grant {
                    let l1_way = self.read_bank[l1].call(key);
                    let l2_way = self.read_bank[l2].call(key);
                    if l1_way.is_some() || l2_way.is_some() {
                        next_match = Some(PairedClearMatch { key, l1_way, l2_way });
                    }
                }
            }
        }
        self.matched_next.set(next_match);
    }
}

#[cl_impl]
impl<
        const NUM_SETS_GLOBAL: usize,
        const BANK_SETS: usize,
        const WAYS: usize,
        const TAG_BITS: usize,
        const FT_SZ: usize,
        const SLOTS: usize,
        const POOL: usize,
        const NUM_BANKS: usize,
    > BTBv2<NUM_SETS_GLOBAL, BANK_SETS, WAYS, TAG_BITS, FT_SZ, SLOTS, POOL, NUM_BANKS>
{
    /// Array-wide invalidate-all flush (§1.6.1).
    #[callee(vis = bypass)]
    pub fn flush_req(&mut self, req: BTBFlushReq) {
        if req.valid {
            self.pending_flush.set(req);
        }
    }

    /// Offer one targeted clear without waiting for the selected bank.
    #[callee(vis = bypass)]
    pub fn clear_req(&mut self, key: u64) {
        self.pending_clear.set(key);
    }

    #[once]
    pub fn up_clear(&mut self) {
        if let Some(key) = self.pending_clear.try_consume() {
            let bank = pure::bank_of(key, FT_SZ as u64, NUM_SETS_GLOBAL, NUM_BANKS);
            let _ = self.clear_banks[bank].try_call(key);
        }
    }

    /// Broadcast flush atomically to every bank once every bank's flush slot is ready.
    #[once]
    pub fn up_flush(&mut self) {
        if self.pending_flush.valid() {
            let mut all_ready = true;
            let mut b = 0;
            while b < NUM_BANKS {
                if !self.flush_banks[b].rdy() {
                    all_ready = false;
                    break;
                }
                b += 1;
            }
            if all_ready {
                let req = self.pending_flush.consume();
                let mut b = 0;
                while b < NUM_BANKS {
                    self.flush_banks[b].call(req);
                    b += 1;
                }
            }
        }
    }
}

// ---- Phase 1B: Lookahead Paired BTB & Dual-Bank L2 Refill (BTBv2 §§2, 4.2a–4.4) ----
// - Registers a pair descriptor candidate from the earlier group leader, holds it
//   through stalls, and invalidates it on redirect/correction/context/code-inv/owner-change.
// - Matches both starts and the entire predicted A member prefix (last-halfword keys).
// - Enforces bit-5 bank separation for lane B, rejects same-bank B, split, alias,
//   wrong prefix, or stale owner generation.
// - Learns descriptors from resolved complete prefixes & alternative B paths.
// - Buffers up to 2 full L2 window refills with backpressure (no silent loss).

use crate::cl::pair_predict::{PairDescriptor, PAIR_DESCRIPTOR_EMPTY};
use crate::cl::types::{BtbOwnerRef, BTB_OWNER_REF_EMPTY};
use ratchet::{probe, PendingBatch, ProbeState};

pub const PAIR_DESC_SETS: usize = 64;
pub const PAIR_DESC_WAYS: usize = 2;
pub const PAIR_REFILL_BUF_DEPTH: usize = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PairDescSlot {
    pub valid: bool,
    pub leader_pc: u64,
    pub owner: BtbOwnerRef,
    pub desc: PairDescriptor,
}

pub const PAIR_DESC_SLOT_EMPTY: PairDescSlot = PairDescSlot {
    valid: false,
    leader_pc: 0,
    owner: BTB_OWNER_REF_EMPTY,
    desc: PAIR_DESCRIPTOR_EMPTY,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct BtbRefillEntry {
    pub valid: bool,
    pub window_base: u64,
    pub bank: u8,
}

pub const BTB_REFILL_EMPTY: BtbRefillEntry = BtbRefillEntry {
    valid: false,
    window_base: 0,
    bank: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PairedBtbLookupReq {
    pub valid: bool,
    pub tid: usize,
    pub a_start: u64,
    pub a_target: u64,
    pub a_member_mask: u16,
    pub is_split: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PairedBtbLookupResp {
    pub candidate_hit: bool,
    pub desc: PairDescriptor,
    pub same_bank_rejected: bool,
    pub stale_owner_rejected: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PairedBtbLearnReq {
    pub valid: bool,
    pub leader_pc: u64,
    pub expected_owner: BtbOwnerRef,
    pub desc: PairDescriptor,
}

#[cl_component]
pub struct LookaheadPairedBtbCL<
    const SETS: usize = PAIR_DESC_SETS,
    const WAYS: usize = PAIR_DESC_WAYS,
> {
    /// Pair descriptor table indexed by leader window.
    #[state(default = [[PAIR_DESC_SLOT_EMPTY; WAYS]; SETS])]
    pub table: [[PairDescSlot; WAYS]; SETS],
    /// Monotonic owner generation per (set, way) for delayed feedback validation.
    #[state(default = [[1; WAYS]; SETS])]
    pub owner_gen: [[u8; WAYS]; SETS],
    /// Registered candidate from the earlier group leader (held through stalls).
    #[state(default = PAIR_DESCRIPTOR_EMPTY)]
    pub reg_candidate: PairDescriptor,
    #[state(default = false)]
    pub reg_candidate_valid: bool,
    /// Dual L2 refill queue with explicit backpressure (no loss).
    #[state(default = [BTB_REFILL_EMPTY; PAIR_REFILL_BUF_DEPTH])]
    pub refill_q: [BtbRefillEntry; PAIR_REFILL_BUF_DEPTH],
    #[state(default = 0)]
    pub refill_count: usize,

    #[probe(state, layer = "perf", default = 0)]
    pub perf_hits: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_learns: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_stale_owner_rejects: ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_refill_backpressure: ProbeState<u64>,

    #[pending(vis = bypass)]
    pending_stage_leader: Pending<u64>,
    #[pending(vis = bypass)]
    pending_invalidate_cand: Pending<bool>,
    #[pending(vis = bypass)]
    pending_learn: Pending<PairedBtbLearnReq>,
    #[pending(vis = bypass)]
    pending_evict_owner: Pending<(usize, usize)>,
    #[pending(vis = bypass)]
    pending_refill_push: PendingBatch<BtbRefillEntry, 2>,
    #[pending(vis = bypass)]
    pending_refill_drain: Pending<usize>,
}

impl<const SETS: usize, const WAYS: usize> LookaheadPairedBtbCL<SETS, WAYS> {
    pub fn construct() -> Self {
        assert!(SETS >= 1 && SETS.is_power_of_two() && WAYS >= 1);
        Self::cl_new()
    }
}

#[cl_impl]
impl<const SETS: usize, const WAYS: usize> LookaheadPairedBtbCL<SETS, WAYS> {
    fn set_of(&self, pc: u64) -> usize {
        ((pc / (FT_SIZE as u64)) as usize) & (SETS - 1)
    }

    fn owner_is_live(&self, owner: BtbOwnerRef) -> bool {
        if !owner.valid {
            return false;
        }
        let s = owner.set as usize;
        let w = owner.way as usize;
        if s >= SETS || w >= WAYS {
            return false;
        }
        self.table[s][w].valid && self.owner_gen[s][w] == owner.gen
    }

    /// Check the currently registered candidate against live A start, target, and full prefix.
    #[callee(vis = bypass)]
    pub fn check_candidate(&mut self, req: PairedBtbLookupReq) -> PairedBtbLookupResp {
        let mut out = PairedBtbLookupResp {
            candidate_hit: false,
            desc: PAIR_DESCRIPTOR_EMPTY,
            same_bank_rejected: false,
            stale_owner_rejected: false,
        };
        if !req.valid || !self.reg_candidate_valid || req.is_split {
            return out;
        }
        let d = self.reg_candidate;
        if !self.owner_is_live(d.owner) {
            out.stale_owner_rejected = true;
            return out;
        }
        if d.tid != req.tid
            || d.expected_a_start != req.a_start
            || d.expected_a_target != req.a_target
            || d.b_start != req.a_target
            || d.a_member_mask != req.a_member_mask
        {
            return out;
        }
        if ((req.a_start ^ d.b_start) & 0x20) == 0 {
            out.same_bank_rejected = true;
            return out;
        }
        out.candidate_hit = true;
        out.desc = d;
        out
    }

    /// Stage the next candidate from the current group leader PC (held if not replaced/invalidated).
    #[callee(vis = bypass)]
    pub fn read_leader_for_next(&mut self, leader_pc: u64) {
        if !self.pending_stage_leader.valid() {
            self.pending_stage_leader.set(leader_pc);
        }
    }

    /// Invalidate registered candidate on redirect, correction, context change, or code invalidation.
    #[callee(vis = bypass)]
    pub fn invalidate_candidate(&mut self) {
        if !self.pending_invalidate_cand.valid() {
            self.pending_invalidate_cand.set(true);
        }
    }

    /// Learn or update a pair descriptor (validates owner if `expected_owner.valid`).
    #[callee(vis = bypass)]
    pub fn learn_descriptor(&mut self, req: PairedBtbLearnReq) {
        if req.valid && !self.pending_learn.valid() {
            self.pending_learn.set(req);
        }
    }

    /// Simulate owner replacement/refill that changes owner generation even on tag hit.
    #[callee(vis = bypass)]
    pub fn evict_owner(&mut self, set: usize, way: usize) {
        self.pending_evict_owner.set((set, way));
    }

    /// Enqueue up to 2 L2 refills with explicit backpressure (returns false if full, no silent drop).
    #[callee(vis = bypass)]
    pub fn push_refill(&mut self, entry: BtbRefillEntry) -> bool {
        if self.refill_count.wrapping_add(self.pending_refill_push.len()) >= PAIR_REFILL_BUF_DEPTH {
            return false;
        }
        self.pending_refill_push.push(entry);
        true
    }

    #[callee(vis = bypass)]
    pub fn drain_refills(&mut self, count: usize) {
        self.pending_refill_drain.set(count);
    }

    #[commit]
    pub fn commit(&mut self) {
        // 1. Owner eviction / generation advance.
        if let Some((es, ew)) = self.pending_evict_owner.try_consume() {
            if es < SETS && ew < WAYS {
                let ng = self.owner_gen[es][ew].wrapping_add(1);
                self.owner_gen[es][ew] = if ng == 0 { 1 } else { ng };
                self.table[es][ew].valid = false;
                if self.reg_candidate_valid
                    && (self.reg_candidate.owner.set as usize) == es
                    && (self.reg_candidate.owner.way as usize) == ew
                {
                    self.reg_candidate_valid = false;
                    self.reg_candidate = PAIR_DESCRIPTOR_EMPTY;
                }
            }
        }

        // 2. Learn descriptor (reject stale owner feedback).
        if let Some(lr) = self.pending_learn.try_consume() {
            if lr.expected_owner.valid && !self.owner_is_live(lr.expected_owner) {
                probe!(self.perf_stale_owner_rejects += 1);
            } else {
                let s = self.set_of(lr.leader_pc);
                let mut target_w: Option<usize> = None;
                let mut w = 0usize;
                while w < WAYS {
                    if self.table[s][w].valid && self.table[s][w].leader_pc == lr.leader_pc {
                        target_w = Some(w);
                        break;
                    }
                    if !self.table[s][w].valid && target_w.is_none() {
                        target_w = Some(w);
                    }
                    w = w.wrapping_add(1);
                }
                let chosen = target_w.unwrap_or(0);
                let ng = self.owner_gen[s][chosen].wrapping_add(1);
                let gen = if ng == 0 { 1 } else { ng };
                self.owner_gen[s][chosen] = gen;
                let owner = BtbOwnerRef {
                    valid: true,
                    set: s as u8,
                    way: chosen as u8,
                    gen,
                };
                let mut d = lr.desc;
                d.valid = true;
                d.owner = owner;
                self.table[s][chosen] = PairDescSlot {
                    valid: true,
                    leader_pc: lr.leader_pc,
                    owner,
                    desc: d,
                };
                probe!(self.perf_learns += 1);
            }
        }

        // 3. Invalidate or stage next leader candidate (invalidate wins; otherwise hold through stalls).
        let inv = self.pending_invalidate_cand.try_consume().unwrap_or(false);
        if inv {
            self.reg_candidate_valid = false;
            self.reg_candidate = PAIR_DESCRIPTOR_EMPTY;
            let _ = self.pending_stage_leader.try_consume();
        } else if let Some(lpc) = self.pending_stage_leader.try_consume() {
            let s = self.set_of(lpc);
            let mut found = false;
            let mut w = 0usize;
            while w < WAYS {
                if self.table[s][w].valid && self.table[s][w].leader_pc == lpc {
                    self.reg_candidate = self.table[s][w].desc;
                    self.reg_candidate_valid = true;
                    found = true;
                    break;
                }
                w = w.wrapping_add(1);
            }
            if !found {
                self.reg_candidate_valid = false;
                self.reg_candidate = PAIR_DESCRIPTOR_EMPTY;
            }
        }

        // 4. Dual L2 refill queue drain -> push (no silent drops).
        if let Some(dn) = self.pending_refill_drain.try_consume() {
            let actual = if dn < self.refill_count { dn } else { self.refill_count };
            let mut i = 0usize;
            while i.wrapping_add(actual) < self.refill_count {
                self.refill_q[i] = self.refill_q[i.wrapping_add(actual)];
                i = i.wrapping_add(1);
            }
            let mut z = self.refill_count.wrapping_sub(actual);
            while z < PAIR_REFILL_BUF_DEPTH {
                self.refill_q[z] = BTB_REFILL_EMPTY;
                z = z.wrapping_add(1);
            }
            self.refill_count = self.refill_count.wrapping_sub(actual);
        }
        for r in self.pending_refill_push.drain() {
            if self.refill_count < PAIR_REFILL_BUF_DEPTH {
                self.refill_q[self.refill_count] = r;
                self.refill_count = self.refill_count.wrapping_add(1);
            } else {
                probe!(self.perf_refill_backpressure += 1);
            }
        }
    }
}
