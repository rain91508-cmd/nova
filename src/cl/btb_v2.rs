//! BTBv2: banked partition wrapper over `NUM_BANKS` `BTBBankV2` children,
//! converted from `btb_v2_cl.py`.
//!
//! Per ADR-0050 D1 / #52:
//! - `BTBv2` owns NO storage and exposes NO array-wide `window_req`,
//!   `update_req`, or `fill_req` port — callers route directly to
//!   `banks[pure::bank_of(pc, ...)]` so each bank's `rdy()` is exact.
//! - `flush_req` broadcasts invalidate-all to every bank. `clear_req` routes
//!   a single last-2-byte key to the bank that owns its set.

use crate::cl::btb_bank_v2::BTBBankV2;
use crate::cl::params::{FT_SIZE, FT_SIZE_SLOTS};
use crate::cl::types::BTBFlushReq;
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, Pending, Sim};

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
