//! Phase 0C: Independent predictor and fetch oracle with negative fixtures.
//!
//! Tracks expected FT allocation tokens, provisional vs. confirmed state,
//! shared BB rows, arbitrary non-adjacent dual-fetch windows, same-edge
//! confirmation bypass, overrides/retries, and pops keyed strictly by
//! thread and bounded hardware identity (`FtToken`).

use std::collections::VecDeque;

use nova::cl::types::{FtToken, TermKind};

#[derive(Clone, Debug, PartialEq, Eq)]
struct OracleFtEntry {
    token: FtToken,
    start_pc: u64,
    window_base: u64,
    end_pc: u64,
    pred_target: u64,
    pred_target_valid: bool,
    term_kind: TermKind,
    provisional: bool,
    bb_idx: Option<u16>,
    needs_cond_evidence: bool,
    has_cond_evidence: bool,
    data_ready: bool,
    fault_pending: bool,
    popped: bool,
}

#[derive(Debug, Default)]
struct PredFetchOracle {
    next_slot: u8,
    slot_gen: [u8; 16],
    queue: VecDeque<OracleFtEntry>,
    delivered_faults: Vec<FtToken>,
    popped_tokens: Vec<FtToken>,
}

impl PredFetchOracle {
    fn admit_pair(
        &mut self,
        tid: u8,
        a_start: u64,
        a_end: u64,
        a_target: u64,
        b_spec: Option<(u64, u64, u64, bool, bool)>, // (start, end, target, is_cond, has_evidence)
    ) -> Result<(FtToken, Option<FtToken>), &'static str> {
        let slot = self.next_slot % 16;
        self.next_slot = self.next_slot.wrapping_add(1);
        let gen = self.slot_gen[slot as usize];
        self.slot_gen[slot as usize] = gen.wrapping_add(1);

        let tok_a = FtToken { valid: true, tid, slot, offset: 0, gen };
        self.queue.push_back(OracleFtEntry {
            token: tok_a,
            start_pc: a_start,
            window_base: a_start & !31,
            end_pc: a_end,
            pred_target: a_target,
            pred_target_valid: a_target != 0,
            term_kind: TermKind::Taken,
            provisional: true,
            bb_idx: None,
            needs_cond_evidence: false,
            has_cond_evidence: true,
            data_ready: false,
            fault_pending: false,
            popped: false,
        });

        let tok_b = if let Some((b_start, b_end, b_target, is_cond, has_ev)) = b_spec {
            if is_cond && !has_ev {
                return Err("missing conditional evidence for lane B");
            }
            let tb = FtToken { valid: true, tid, slot, offset: 1, gen };
            self.queue.push_back(OracleFtEntry {
                token: tb,
                start_pc: b_start,
                window_base: b_start & !31,
                end_pc: b_end,
                pred_target: b_target,
                pred_target_valid: b_target != 0,
                term_kind: if b_target != 0 { TermKind::Taken } else { TermKind::NoTerminal },
                provisional: true,
                bb_idx: None,
                needs_cond_evidence: is_cond,
                has_cond_evidence: has_ev,
                data_ready: false,
                fault_pending: false,
                popped: false,
            });
            Some(tb)
        } else {
            None
        };

        Ok((tok_a, tok_b))
    }

    fn receive_icache_reply(&mut self, token: FtToken, fault: bool) -> Result<(), &'static str> {
        let entry = self
            .queue
            .iter_mut()
            .find(|e| e.token == token)
            .ok_or("stale generation or cancelled FT token on ICache reply")?;
        entry.data_ready = true;
        entry.fault_pending = fault;
        Ok(())
    }

    fn confirm(&mut self, token: FtToken, bb_idx: u16) -> Result<(), &'static str> {
        let idx = self
            .queue
            .iter()
            .position(|e| e.token == token)
            .ok_or("stale generation or unknown token on confirm")?;
        // Strict in-order confirmation: B cannot pass A.
        if self.queue.iter().take(idx).any(|older| older.provisional) {
            return Err("out-of-order confirm: younger lane B passed older lane A");
        }
        let e = &mut self.queue[idx];
        if !e.provisional {
            return Err("duplicate confirm on already confirmed FT");
        }
        if e.needs_cond_evidence && !e.has_cond_evidence {
            return Err("confirm rejected: missing conditional evidence");
        }
        e.provisional = false;
        e.bb_idx = Some(bb_idx);
        Ok(())
    }

    fn deliver_fault(&mut self, token: FtToken) -> Result<(), &'static str> {
        let head = self.queue.front().ok_or("empty FTQ on fault delivery")?;
        if head.token != token {
            return Err("non-head fault delivery");
        }
        if head.provisional {
            return Err("early fault delivery on provisional FT is prohibited");
        }
        if !head.fault_pending {
            return Err("no pending fault on FT");
        }
        self.delivered_faults.push(token);
        Ok(())
    }

    fn pop(&mut self, token: FtToken) -> Result<(), &'static str> {
        if self.popped_tokens.contains(&token) {
            return Err("duplicate pop of FT token");
        }
        let head = self.queue.front().ok_or("pop on empty FTQ")?;
        if head.token != token {
            return Err("out-of-order pop: younger FT passed older FT");
        }
        if head.provisional || !head.data_ready {
            return Err("cannot pop unconfirmed or unready FT");
        }
        let mut popped = self.queue.pop_front().unwrap();
        popped.popped = true;
        self.popped_tokens.push(popped.token);
        Ok(())
    }

    fn override_cut_suffix(&mut self, token: FtToken, new_target: u64) -> Result<(), &'static str> {
        let idx = self
            .queue
            .iter()
            .position(|e| e.token == token)
            .ok_or("stale token on override")?;
        self.queue[idx].pred_target = new_target;
        self.queue[idx].pred_target_valid = new_target != 0;
        self.queue.truncate(idx + 1);
        Ok(())
    }
}

#[test]
fn oracle_happy_path_paired_same_edge_confirm_and_shared_bb() {
    let mut o = PredFetchOracle::default();
    let (tok_a, tok_b) = o
        .admit_pair(0, 0x1000, 0x1004, 0x20a0, Some((0x20a0, 0x20a4, 0x3400, true, true)))
        .unwrap();
    let tok_b = tok_b.unwrap();

    // Arbitrary non-adjacent windows can return reversed replies.
    o.receive_icache_reply(tok_b, false).unwrap();
    o.receive_icache_reply(tok_a, false).unwrap();

    // Same-edge confirmation in order, sharing a BB row.
    o.confirm(tok_a, 7).unwrap();
    o.confirm(tok_b, 7).unwrap();
    o.pop(tok_a).unwrap();
    o.pop(tok_b).unwrap();
    assert_eq!(o.popped_tokens, vec![tok_a, tok_b]);
}

#[test]
fn negative_b_passing_a_is_rejected() {
    let mut o = PredFetchOracle::default();
    let (_tok_a, tok_b) = o
        .admit_pair(0, 0x1000, 0x1004, 0x20a0, Some((0x20a0, 0x20a4, 0x3400, false, true)))
        .unwrap();
    let err = o.confirm(tok_b.unwrap(), 1).unwrap_err();
    assert!(err.contains("B passed older lane A"), "got: {err}");
}

#[test]
fn negative_duplicate_pop_is_rejected() {
    let mut o = PredFetchOracle::default();
    let (tok_a, _) = o.admit_pair(0, 0x1000, 0x1004, 0x20a0, None).unwrap();
    o.receive_icache_reply(tok_a, false).unwrap();
    o.confirm(tok_a, 2).unwrap();
    o.pop(tok_a).unwrap();
    let err = o.pop(tok_a).unwrap_err();
    assert!(err.contains("duplicate pop"), "got: {err}");
}

#[test]
fn negative_missing_conditional_evidence_is_rejected() {
    let mut o = PredFetchOracle::default();
    let err = o
        .admit_pair(0, 0x1000, 0x1004, 0x20a0, Some((0x20a0, 0x20a4, 0x3400, true, false)))
        .unwrap_err();
    assert!(err.contains("missing conditional evidence"), "got: {err}");
}

#[test]
fn negative_stale_generation_reply_and_confirm_rejected() {
    let mut o = PredFetchOracle::default();
    let (tok_a, tok_b) = o
        .admit_pair(0, 0x1000, 0x1004, 0x20a0, Some((0x20a0, 0x20a4, 0x3400, false, true)))
        .unwrap();
    let tok_b = tok_b.unwrap();
    // Override on A cuts B from the queue.
    o.override_cut_suffix(tok_a, 0x4000).unwrap();
    assert!(o.receive_icache_reply(tok_b, false).is_err());
    assert!(o.confirm(tok_b, 3).is_err());

    // Wrong generation on A is also rejected.
    let stale_a = FtToken { gen: tok_a.gen.wrapping_add(1), ..tok_a };
    assert!(o.receive_icache_reply(stale_a, false).is_err());
}

#[test]
fn negative_early_fault_delivery_on_provisional_ft_rejected() {
    let mut o = PredFetchOracle::default();
    let (tok_a, _) = o.admit_pair(0, 0x1000, 0x1004, 0x20a0, None).unwrap();
    o.receive_icache_reply(tok_a, true).unwrap();
    let err = o.deliver_fault(tok_a).unwrap_err();
    assert!(err.contains("provisional FT"), "got: {err}");

    // Once confirmed, fault delivery succeeds.
    o.confirm(tok_a, 4).unwrap();
    o.deliver_fault(tok_a).unwrap();
}
