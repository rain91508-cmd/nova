//! Phase 0D: Independent delivery and backend oracle with negative fixtures.
//!
//! Tracks original instruction boundaries, expanded micro-op order,
//! speculative/committed rename map snapshots, per-thread delivery/dispatch
//! credits, issue-queue writes (including atomic 2-slot scalar store
//! reservation), and per-handoff counters.

use std::collections::{HashMap, HashSet, VecDeque};

use nova::cl::types::pure::rob_tag_pack;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct UopRecord {
    orig_id: u32,
    uop_idx: u8,
    is_last_uop: bool,
    arch_rd: Option<u8>,
    phys_rd: Option<u16>,
    is_scalar_store: bool,
    rob_tag: u16,
}

#[derive(Debug, Default)]
struct HandoffCounters {
    delivery_appends: usize,
    rename_accepts: usize,
    dispatch_inserts: usize,
    wakeups_accepted: usize,
}

#[derive(Debug)]
struct DeliveryBackendOracle {
    delivery_q: VecDeque<UopRecord>,
    seen_append_keys: HashSet<(u32, u8)>,
    spec_map: HashMap<u8, u16>,
    live_rob_tags: HashSet<u16>,
    mem_iq_free: usize,
    counters: HandoffCounters,
}

impl DeliveryBackendOracle {
    fn new(mem_iq_free: usize) -> Self {
        Self {
            delivery_q: VecDeque::new(),
            seen_append_keys: HashSet::new(),
            spec_map: HashMap::new(),
            live_rob_tags: HashSet::new(),
            mem_iq_free,
            counters: HandoffCounters::default(),
        }
    }

    fn append_delivery(&mut self, batch: &[UopRecord]) -> Result<(), &'static str> {
        for &u in batch {
            let key = (u.orig_id, u.uop_idx);
            if !self.seen_append_keys.insert(key) {
                return Err("duplicate append detected in delivery queue");
            }
            self.delivery_q.push_back(u);
            self.counters.delivery_appends += 1;
        }
        Ok(())
    }

    fn rename_accept_prefix(
        &mut self,
        presented: usize,
        accepted: usize,
        applied_map_updates: &[(u8, u16)],
        retained_suffix_len: usize,
    ) -> Result<(), &'static str> {
        if accepted > presented || presented > self.delivery_q.len() {
            return Err("invalid presentation/acceptance prefix");
        }
        let expected_retained = presented - accepted;
        if retained_suffix_len != expected_retained {
            return Err("lost suffix on partial acceptance");
        }
        let mut expected_updates = Vec::new();
        for _ in 0..accepted {
            let u = self.delivery_q.pop_front().unwrap();
            self.live_rob_tags.insert(u.rob_tag);
            if let (Some(rd), Some(prd)) = (u.arch_rd, u.phys_rd) {
                expected_updates.push((rd, prd));
                self.spec_map.insert(rd, prd);
            }
            self.counters.rename_accepts += 1;
        }
        if applied_map_updates != expected_updates.as_slice() {
            return Err("skipped or mismatched map update during rename accept");
        }
        Ok(())
    }

    fn dispatch_mem_uop(&mut self, u: UopRecord, reserved_slots: usize) -> Result<(), &'static str> {
        if u.is_scalar_store {
            if reserved_slots != 2 {
                return Err("erroneous partial store reservation: scalar store requires atomic 2 slots");
            }
            if self.mem_iq_free < 2 {
                return Err("insufficient mem IQ slots for atomic scalar store");
            }
            self.mem_iq_free -= 2;
        } else {
            if reserved_slots != 1 || self.mem_iq_free < 1 {
                return Err("invalid non-store mem reservation");
            }
            self.mem_iq_free -= 1;
        }
        self.counters.dispatch_inserts += 1;
        Ok(())
    }

    fn cancel_rob_tag(&mut self, rob_tag: u16) {
        self.live_rob_tags.remove(&rob_tag);
    }

    fn deliver_wakeup(&mut self, producer_rob_tag: u16) -> Result<(), &'static str> {
        if !self.live_rob_tags.contains(&producer_rob_tag) {
            return Err("stale wakeup from cancelled or retired ROB generation");
        }
        self.counters.wakeups_accepted += 1;
        Ok(())
    }
}

fn sample_uop(orig_id: u32, uop_idx: u8, rd: Option<u8>, prd: Option<u16>, store: bool, tag: u16) -> UopRecord {
    UopRecord {
        orig_id,
        uop_idx,
        is_last_uop: true,
        arch_rd: rd,
        phys_rd: prd,
        is_scalar_store: store,
        rob_tag: tag,
    }
}

#[test]
fn oracle_happy_path_delivery_rename_dispatch_and_wakeup() {
    let mut o = DeliveryBackendOracle::new(12);
    let t0 = rob_tag_pack(0, 0);
    let t1 = rob_tag_pack(0, 1);
    let u0 = sample_uop(1, 0, Some(5), Some(40), false, t0);
    let u1 = sample_uop(2, 0, None, None, true, t1);

    o.append_delivery(&[u0, u1]).unwrap();
    o.rename_accept_prefix(2, 1, &[(5, 40)], 1).unwrap();
    assert_eq!(o.delivery_q.len(), 1);
    o.rename_accept_prefix(1, 1, &[], 0).unwrap();
    o.dispatch_mem_uop(u1, 2).unwrap();
    o.deliver_wakeup(t0).unwrap();
    assert_eq!(o.counters.delivery_appends, 2);
    assert_eq!(o.counters.rename_accepts, 2);
    assert_eq!(o.counters.dispatch_inserts, 1);
    assert_eq!(o.counters.wakeups_accepted, 1);
}

#[test]
fn negative_lost_suffix_detected() {
    let mut o = DeliveryBackendOracle::new(12);
    let u0 = sample_uop(1, 0, Some(1), Some(32), false, rob_tag_pack(0, 0));
    let u1 = sample_uop(2, 0, Some(2), Some(33), false, rob_tag_pack(0, 1));
    o.append_delivery(&[u0, u1]).unwrap();
    let err = o.rename_accept_prefix(2, 1, &[(1, 32)], 0).unwrap_err();
    assert!(err.contains("lost suffix"), "got: {err}");
}

#[test]
fn negative_duplicate_append_detected() {
    let mut o = DeliveryBackendOracle::new(12);
    let u0 = sample_uop(1, 0, Some(1), Some(32), false, rob_tag_pack(0, 0));
    o.append_delivery(&[u0]).unwrap();
    let err = o.append_delivery(&[u0]).unwrap_err();
    assert!(err.contains("duplicate append"), "got: {err}");
}

#[test]
fn negative_skipped_map_update_detected() {
    let mut o = DeliveryBackendOracle::new(12);
    let u0 = sample_uop(1, 0, Some(7), Some(50), false, rob_tag_pack(0, 0));
    o.append_delivery(&[u0]).unwrap();
    let err = o.rename_accept_prefix(1, 1, &[], 0).unwrap_err();
    assert!(err.contains("skipped or mismatched map update"), "got: {err}");
}

#[test]
fn negative_stale_wakeup_detected() {
    let mut o = DeliveryBackendOracle::new(12);
    let t0 = rob_tag_pack(0, 0);
    let u0 = sample_uop(1, 0, Some(3), Some(34), false, t0);
    o.append_delivery(&[u0]).unwrap();
    o.rename_accept_prefix(1, 1, &[(3, 34)], 0).unwrap();
    o.cancel_rob_tag(t0);
    let err = o.deliver_wakeup(t0).unwrap_err();
    assert!(err.contains("stale wakeup"), "got: {err}");
}

#[test]
fn negative_erroneous_partial_store_reservation_detected() {
    let mut o = DeliveryBackendOracle::new(12);
    let st = sample_uop(10, 0, None, None, true, rob_tag_pack(0, 5));
    let err = o.dispatch_mem_uop(st, 1).unwrap_err();
    assert!(err.contains("partial store reservation"), "got: {err}");
}
