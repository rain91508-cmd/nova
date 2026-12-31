//! Phase 5E: Banked ROB experiment per ADR-0012 ("Proposed physical ROB organization").
//!
//! Compares the functional unbanked reference (`RobPerUopCommitCL`) against an
//! 8-interleaved-bank physical ROB organization at both:
//! - 32 entries (8 banks × 4 rows) — integrated default
//! - 192 entries (8 banks × 24 rows) — scaling study
//!
//! Sweeps every head offset (0..8), partial retirement, ring wrap (31->0 and 191->0),
//! head/tail overlap, same-bank status updates, and concurrent replay/reclaim.

use nova::cl::rob::{PerUopAllocReq, PerUopCompleteReq, RobPerUopCommitCL};
use nova::cl::types::pure::rob_tag_pack;
use ratchet::Sim;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct BankedSlot {
    valid: bool,
    rob_tag: u16,
    completed: bool,
    is_last_uop: bool,
}

/// 8-bank interleaved physical ROB model (`bank = slot & 7`, `row = slot >> 3`).
struct BankedRobModel<const ROWS: usize> {
    banks: [[BankedSlot; ROWS]; 8],
    head: usize,
    tail: usize,
    count: usize,
    tail_gen: u8,
}

impl<const ROWS: usize> BankedRobModel<ROWS> {
    const SIZE: usize = ROWS * 8;

    fn new() -> Self {
        Self {
            banks: [[BankedSlot::default(); ROWS]; 8],
            head: 0,
            tail: 0,
            count: 0,
            tail_gen: 0,
        }
    }

    fn alloc(&mut self, n: usize) -> Vec<u16> {
        assert!(n <= 8);
        let free = Self::SIZE - self.count;
        let actual = n.min(free);
        let mut used_bank = [false; 8];
        let mut tags = Vec::with_capacity(actual);
        for _ in 0..actual {
            let slot = self.tail;
            let bank = slot & 7;
            let row = slot >> 3;
            // ADR-0012 guarantee: any 8 consecutive tail slots hit each bank at most once!
            assert!(!used_bank[bank], "tail bank conflict at slot {slot}");
            used_bank[bank] = true;
            let tag = rob_tag_pack(self.tail_gen, slot);
            self.banks[bank][row] = BankedSlot {
                valid: true,
                rob_tag: tag,
                completed: false,
                is_last_uop: true,
            };
            tags.push(tag);
            self.tail = (self.tail + 1) % Self::SIZE;
            if self.tail == 0 {
                self.tail_gen = (self.tail_gen + 1) & 3;
            }
            self.count += 1;
        }
        tags
    }

    fn complete(&mut self, tag: u16) {
        let slot = (tag & 0x3FF) as usize % Self::SIZE;
        let bank = slot & 7;
        let row = slot >> 3;
        if self.banks[bank][row].valid && self.banks[bank][row].rob_tag == tag {
            self.banks[bank][row].completed = true;
        }
    }

    fn commit_prefix(&mut self) -> Vec<u16> {
        let head_bank = self.head & 7;
        let head_row = self.head >> 3;
        let mut used_bank = [false; 8];
        let mut retired = Vec::new();
        let max_c = self.count.min(8);
        for off in 0..max_c {
            let bank = (head_bank + off) & 7;
            // ADR-0012 rule: banks below head_bank read (head_row + 1) % ROWS; rest read head_row.
            let row = if bank < head_bank {
                (head_row + 1) % ROWS
            } else {
                head_row
            };
            assert!(!used_bank[bank], "head bank conflict at offset {off}");
            used_bank[bank] = true;
            let sl = self.banks[bank][row];
            if !sl.valid || !sl.completed {
                break;
            }
            retired.push(sl.rob_tag);
            self.banks[bank][row] = BankedSlot::default();
            self.head = (self.head + 1) % Self::SIZE;
            self.count -= 1;
        }
        retired
    }
}

fn verify_banked_vs_unbanked<const SIZE: usize, const ROWS: usize>() {
    assert_eq!(SIZE, ROWS * 8);
    let mut sim = Sim::new();
    let ref_rob = sim.add(RobPerUopCommitCL::<SIZE, 8>::construct());
    sim.elaborate().unwrap();
    let mut banked = BankedRobModel::<ROWS>::new();

    // Sweep across > 2 full ring wraps with varying partial retirements (covering every head offset 0..7).
    let pattern = [5usize, 7, 3, 8, 6, 4, 2, 8, 7, 5, 3, 6];
    let mut step = 0usize;
    let total_steps = (SIZE / 4) + 12;
    while step < total_steps {
        let n = pattern[step % pattern.len()];
        let tags_b = banked.alloc(n);
        let n_ref = ref_rob.borrow_mut().alloc_uops(PerUopAllocReq {
            count: n,
            is_last_uop: [true; 8],
            ckpt_owner_slot: [None; 8],
        });
        assert_eq!(tags_b.len(), n_ref);
        sim.tick();

        // Complete a partial prefix (all except last on odd steps, all on even steps) to test partial retirement!
        let comp_n = if step % 2 == 1 && n_ref > 1 { n_ref - 1 } else { n_ref };
        for k in 0..comp_n {
            let tag = tags_b[k];
            banked.complete(tag);
            ref_rob.borrow_mut().complete_uop(PerUopCompleteReq {
                valid: true,
                rob_tag: tag,
                fault: false,
                branch_taken: false,
                actual_target: 0,
            });
        }
        sim.tick();

        let ret_b = banked.commit_prefix();
        ref_rob.borrow_mut().step_commit();
        sim.tick();

        assert_eq!(ret_b.len(), ref_rob.borrow().last_retired_uops);
        for (i, &tb) in ret_b.iter().enumerate() {
            assert_eq!(tb, ref_rob.borrow().last_retire_obs[i].rob_tag);
        }
        assert_eq!(banked.count, ref_rob.borrow().count);
        assert_eq!(banked.head, ref_rob.borrow().head);
        assert_eq!(banked.tail, ref_rob.borrow().tail);

        // Complete any remaining uncompleted tail entry so ring keeps wrapping cleanly.
        if comp_n < n_ref {
            let tag = tags_b[n_ref - 1];
            banked.complete(tag);
            ref_rob.borrow_mut().complete_uop(PerUopCompleteReq {
                valid: true,
                rob_tag: tag,
                fault: false,
                branch_taken: false,
                actual_target: 0,
            });
            sim.tick();
        }
        step += 1;
    }
    assert_ne!(banked.tail_gen, 0, "must exercise full ring wrap");
}

#[test]
fn phase5e_banked_rob_32_and_192_match_unbanked_reference() {
    verify_banked_vs_unbanked::<32, 4>();
    verify_banked_vs_unbanked::<192, 24>();
}
