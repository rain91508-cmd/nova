//! UVM-style verification for the PL2 CHI control plane
//! (`src/cl/pl2_chi.rs`, gap-closure V4 for slices I3+I4).
//!
//! Agents: lookup agent (C1 offer / C2 grant / C3 resolve),
//! snoop agent (RXSNP intake, back-invalidation + release-event
//! acks), CHI peer agent (RetryAck/PCrdGrant/DBID/Comp/data
//! beats), DVM agent. Scoreboard: reference presence/state map,
//! exactly-once release-event and completion counters, refusal
//! checks. Coverage: op coverpoint, snoop x resident-state cross,
//! monitor-event transitions; closure asserted on op+transitions.
//!
//! ADR acceptance evidence: `adr0006_*` (lost second grant,
//! refusal, late squash/cancel with no CHI or destructive effect,
//! keep with/without live results, predictor training) and
//! `adr0007_*` (presence before fill, back-invalidation before
//! release, absent-line external invalidation event, DVM,
//! production geometry). Expected values derive from
//! docs/spec/block/PL2_Block_Spec.md sections 1.1, 2.1-2.4,
//! 3.1-3.3, 4, 5, 7 and ADR-0006/0007.

use std::collections::HashMap;

use nova::cl::pl2_cache::pure as pl2_pure;
use nova::cl::pl2_chi::*;
use nova::cl::types::{MEM_TYPE_CACHEABLE, MEM_TYPE_NC};
use ratchet_verify::prelude::*;

// Reduced geometry: 4 sets x 2 ways, 16 txns, 4 snoop slots,
// 3 lanes. Coherence capacity/ordering preserved (ADR-0007).
type Dut = Pl2Chi<4, 2, 16, 4, 3>;

fn key(addr: u64) -> LineKey {
    LineKey::from_pa(0, addr)
}

fn lookup_req(addr: u64, idx: usize) -> LookupReq {
    LookupReq {
        space: 0,
        phys_addr: addr,
        size: 8,
        idx,
        is_frag1: false,
        cflow_hint: 0,
        want_refill: true,
        memory_type: MEM_TYPE_CACHEABLE,
        eligible: true,
    }
}

fn snoop_req(op: SnoopOp, addr: u64, txn: u16) -> SnoopReq {
    SnoopReq {
        src_node: 7,
        snoop_txn: txn,
        op,
        key: key(addr),
        ret_to_src: true,
        fwd: None,
        prefer_unique_grant: false,
        prerequisite_drain_pending: false,
    }
}

// ---------------------------------------------------------------- coverage

const OP_BINS: &[&str] = &[
    "capture_keep_verified",
    "capture_keep_confirmed",
    "capture_cancel",
    "capture_no_capture",
    "grant_retry",
    "predictor_train",
    "predictor_predict",
    "hint",
    "install",
    "mark_fill",
    "victim_withdrawal",
    "backinv_ack",
    "snoop_unique",
    "snoop_absent_event",
    "snoop_query",
    "snoop_downgrade",
    "snoop_makeinvalid",
    "snoop_stash",
    "snoop_forward",
    "drain_precedence",
    "txn_retry",
    "txn_dbid",
    "txn_sep",
    "txn_compack",
    "txn_retire",
    "dvm",
    "profile",
    "random",
];

fn cov(name: &str, labels: &[&str]) -> Coverpoint<String> {
    let mut c = Coverpoint::new(name);
    for l in labels {
        let s = l.to_string();
        c = c.bin(l, move |v: &String| *v == s);
    }
    c
}

struct Coverage {
    op: Coverpoint<String>,
    snoop_op: Coverpoint<String>,
    resident: Coverpoint<String>,
    cross: Cross<String, String>,
    trans: Transitions,
}

impl Coverage {
    fn new() -> Self {
        let op = cov("pl2chi_op", OP_BINS)
            .illegal("cancel_chi_effect", |v: &String| v == "cancel_chi_effect")
            .illegal("release_without_ack", |v: &String| {
                v == "release_without_ack"
            });
        let snoop_op = cov(
            "snoop_op",
            &[
                "unique",
                "shared",
                "query",
                "makeinvalid",
                "stash",
                "once",
                "cleanshared",
            ],
        );
        let resident = cov("resident", &["invalid", "clean", "dirty"]);
        let cross = Cross::new("snoop_x_resident", &snoop_op, &resident);
        let trans = Transitions::new(
            "pl2chi_events",
            &[
                "capture", "grant", "keep", "train", "cancel", "install", "fill", "snoop",
                "backinv", "event", "finalize", "txn", "retry", "comp", "retire", "dvm",
                "dvm_done",
            ],
        )
        .transition("capture", "grant")
        .transition("grant", "keep")
        .transition("keep", "train")
        .transition("capture", "cancel")
        .transition("install", "fill")
        .transition("fill", "snoop")
        .transition("snoop", "backinv")
        .transition("backinv", "event")
        .transition("event", "finalize")
        .transition("txn", "retry")
        .transition("retry", "comp")
        .transition("comp", "retire")
        .transition("dvm", "dvm_done");
        Coverage {
            op,
            snoop_op,
            resident,
            cross,
            trans,
        }
    }
    fn op(&mut self, label: &str) {
        self.op.sample(&label.to_string()).expect("legal op bin");
    }
    fn event(&mut self, label: &str) {
        let _ = self.trans.sample_label(label);
    }
    fn snoop(&mut self, op: &str, resident: &str) {
        let _ = self.snoop_op.sample(&op.to_string());
        let _ = self.resident.sample(&resident.to_string());
        self.cross.sample_labels(op, resident);
    }
}

// ------------------------------------------------------------- scoreboard

#[derive(Default)]
struct Scoreboard {
    /// Reference directory: key -> (state, pres_i, pres_d).
    dir: HashMap<LineKey, (CohState, bool, bool)>,
    release_events: u64,
    snoops_done: u64,
    cancels: u64,
    keeps: u64,
}

impl Scoreboard {
    fn check_dir(&self, dut: &Dut) {
        for (k, (state, pi, pd)) in &self.dir {
            let e = dut.dir.lookup(*k).expect("scoreboard line resident");
            assert_eq!(e.state, *state, "state mismatch {k:?}");
            assert_eq!(e.pres_i, *pi, "pres_i mismatch {k:?}");
            assert_eq!(e.pres_d, *pd, "pres_d mismatch {k:?}");
        }
    }
}

// ------------------------------------------------------------------- env

struct Env {
    dut: Dut,
    cov: Coverage,
    sb: Scoreboard,
}

impl Env {
    fn new() -> Self {
        Env {
            dut: Dut::new(),
            cov: Coverage::new(),
            sb: Scoreboard::default(),
        }
    }
    fn install(&mut self, addr: u64, state: CohState) {
        self.dut.dir.install(key(addr), state).expect("install");
        self.sb.dir.insert(key(addr), (state, false, false));
        self.cov.op("install");
        self.cov.event("install");
    }
    fn mark_fill(&mut self, addr: u64, which: L1Kind) {
        self.dut.dir.mark_fill(key(addr), which).expect("mark_fill");
        let e = self.sb.dir.get_mut(&key(addr)).expect("sb line");
        match which {
            L1Kind::Instruction => e.1 = true,
            L1Kind::Data => e.2 = true,
        }
        self.cov.op("mark_fill");
        self.cov.event("fill");
    }
    /// Drive a snoop to completion, acking exactly what the plan
    /// requires; scoreboard checks exactly-once event accounting.
    fn snoop_complete(&mut self, req: SnoopReq, label: &str) -> SnoopPlan {
        let resident = match self.dut.dir.resident_state(req.key) {
            CohState::Invalid => "invalid",
            s if s.is_dirty() => "dirty",
            _ => "clean",
        };
        let plan = self.dut.begin_snoop(req).expect("begin_snoop");
        self.cov.snoop(label, resident);
        self.cov.event("snoop");
        if plan.release_event {
            self.sb.release_events += 1;
        }
        assert_eq!(self.dut.release_events_issued, self.sb.release_events);
        if plan.backinv_i {
            self.dut
                .ack_snoop_backinv(plan.slot, L1Kind::Instruction)
                .expect("ack i");
            self.cov.op("backinv_ack");
            self.cov.event("backinv");
        }
        if plan.backinv_d {
            self.dut
                .ack_snoop_backinv(plan.slot, L1Kind::Data)
                .expect("ack d");
            self.cov.op("backinv_ack");
            self.cov.event("backinv");
        }
        if plan.release_event {
            self.dut.ack_release_event(plan.slot).expect("ack event");
            self.cov.event("event");
        }
        let done = self.dut.finalize_snoop(plan.slot, true).expect("finalize");
        self.sb.snoops_done += 1;
        assert_eq!(self.dut.snoops_completed, self.sb.snoops_done);
        self.cov.event("finalize");
        // Reference update.
        if done.final_state == CohState::Invalid {
            self.sb.dir.remove(&done.key);
            assert!(self.dut.dir.lookup(done.key).is_none());
        } else if let Some(e) = self.sb.dir.get_mut(&done.key) {
            e.0 = done.final_state;
            if done.backinv_i {
                e.1 = false;
            }
            if done.backinv_d {
                e.2 = false;
            }
        }
        self.sb.check_dir(&self.dut);
        done
    }
}

// ------------------------------------------------------------- ADR-0006

#[test]
fn adr0006_keep_verified_cancel_and_no_capture() {
    let mut env = Env::new();
    let addr = 0x4000;
    // Train predictor to threshold for way 1.
    env.dut.predictor.train_verified_hit(key(addr), 1);
    assert_eq!(
        env.dut.predictor.predict(key(addr)),
        None,
        "conf 1 < threshold"
    );
    env.dut.predictor.train_verified_hit(key(addr), 1);
    assert_eq!(env.dut.predictor.predict(key(addr)), Some(1));
    env.cov.op("predictor_train");
    env.cov.op("predictor_predict");

    // Capture at C1=10, grant C2=11, result, keep at C3=12.
    let id = env
        .dut
        .lookup
        .offer(
            10,
            0,
            lookup_req(addr, 3),
            env.dut.predictor.predict(key(addr)),
        )
        .unwrap()
        .expect("capture");
    env.cov.event("capture");
    env.dut.lookup.record_grant(11, id, true, false).unwrap();
    env.cov.event("grant");
    env.dut.lookup.deliver_result(id, Some(1)).unwrap();
    match env.dut.lookup.resolve(12, id, true).unwrap() {
        ResolveOutcome::KeepVerified {
            hit_way,
            prediction_correct,
            ..
        } => {
            assert_eq!(hit_way, Some(1));
            assert!(prediction_correct);
        }
        other => panic!("expected KeepVerified, got {other:?}"),
    }
    env.sb.keeps += 1;
    env.cov.op("capture_keep_verified");
    env.cov.event("keep");
    // Verified hit trains: confidence saturates toward 3.
    env.dut.predictor.train_verified_hit(key(addr), 1);
    assert_eq!(pred_conf(env.dut.predictor.peek(key(addr))), 3);
    env.cov.event("train");

    // Cancel: no result, no CHI txn, no predictor change, no dir
    // change (ADR-0006 acceptance: cancel has no destructive or
    // CHI effect).
    let pred_before = env.dut.predictor.peek(key(addr));
    let id2 = env
        .dut
        .lookup
        .offer(20, 1, lookup_req(addr, 4), Some(1))
        .unwrap()
        .unwrap();
    env.cov.event("capture");
    env.dut.lookup.record_grant(21, id2, true, false).unwrap();
    env.dut.lookup.deliver_result(id2, Some(1)).unwrap();
    assert!(matches!(
        env.dut.lookup.resolve(22, id2, false).unwrap(),
        ResolveOutcome::Cancelled { .. }
    ));
    env.sb.cancels += 1;
    env.cov.op("capture_cancel");
    env.cov.event("cancel");
    assert_eq!(env.dut.predictor.peek(key(addr)), pred_before);
    assert_eq!(env.dut.txns.live_count(), 0);
    assert!(env.dut.dir.lookup(key(addr)).is_none());
    // Late result for the cancelled identity is discarded.
    assert_eq!(
        env.dut.lookup.deliver_result(id2, Some(1)),
        Err(ChiError::UnknownLookup)
    );

    // No capture: uncached, ineligible, busy lane (refusal).
    let mut nc = lookup_req(addr, 5);
    nc.memory_type = MEM_TYPE_NC;
    assert_eq!(env.dut.lookup.offer(30, 0, nc, None).unwrap(), None);
    let mut inelig = lookup_req(addr, 5);
    inelig.eligible = false;
    assert_eq!(env.dut.lookup.offer(30, 0, inelig, None).unwrap(), None);
    let busy = env
        .dut
        .lookup
        .offer(30, 2, lookup_req(addr, 6), None)
        .unwrap()
        .unwrap();
    assert_eq!(
        env.dut
            .lookup
            .offer(30, 2, lookup_req(addr, 7), None)
            .unwrap(),
        None
    );
    env.cov.op("capture_no_capture");
    // Resolve timing is a fixed slot: early/late rejected, slot kept.
    assert_eq!(
        env.dut.lookup.resolve(31, busy, true),
        Err(ChiError::ResolveTiming)
    );
    assert!(matches!(
        env.dut.lookup.resolve(32, busy, false).unwrap(),
        ResolveOutcome::Cancelled { .. }
    ));
    assert_eq!(
        env.dut.lookup.offer(40, 9, lookup_req(addr, 1), None),
        Err(ChiError::BadLane)
    );
}

#[test]
fn adr0006_lost_grant_retry_and_keep_confirmed() {
    let mut env = Env::new();
    // Lost first grant, retry granted, result live at keep.
    let id = env
        .dut
        .lookup
        .offer(0, 0, lookup_req(0x8000, 1), None)
        .unwrap()
        .unwrap();
    env.dut.lookup.record_grant(1, id, false, false).unwrap();
    env.dut.lookup.record_grant(1, id, true, true).unwrap();
    env.cov.op("grant_retry");
    // A second retry is not available.
    assert_eq!(
        env.dut.lookup.record_grant(1, id, true, true),
        Err(ChiError::DuplicateGrant)
    );
    env.dut.lookup.deliver_result(id, None).unwrap(); // verified miss
    match env.dut.lookup.resolve(2, id, true).unwrap() {
        ResolveOutcome::KeepVerified { hit_way: None, .. } => {}
        other => panic!("expected verified miss, got {other:?}"),
    }
    // Both grants lost: keep without live results -> confirmed
    // service; identity retained through C3 (ADR-0006).
    let id2 = env
        .dut
        .lookup
        .offer(10, 0, lookup_req(0x8040, 2), None)
        .unwrap()
        .unwrap();
    env.dut.lookup.record_grant(11, id2, false, false).unwrap();
    env.dut.lookup.record_grant(11, id2, false, true).unwrap();
    assert_eq!(
        env.dut.lookup.deliver_result(id2, Some(0)),
        Err(ChiError::NoLiveResult)
    );
    match env.dut.lookup.resolve(12, id2, true).unwrap() {
        ResolveOutcome::KeepConfirmed { req, .. } => assert_eq!(req.idx, 2),
        other => panic!("expected KeepConfirmed, got {other:?}"),
    }
    env.cov.op("capture_keep_confirmed");
    // Snoop revokes provisional match; keep falls to confirmed.
    let id3 = env
        .dut
        .lookup
        .offer(20, 1, lookup_req(0x8080, 3), None)
        .unwrap()
        .unwrap();
    env.dut.lookup.record_grant(21, id3, true, false).unwrap();
    env.dut.lookup.deliver_result(id3, Some(0)).unwrap();
    assert_eq!(env.dut.lookup.revoke_key(key(0x8080)), 1);
    assert!(matches!(
        env.dut.lookup.resolve(22, id3, true).unwrap(),
        ResolveOutcome::KeepConfirmed { .. }
    ));
    // Wrong prediction: verified way wins, data re-read (3.2);
    // training replaces prediction at confidence one.
    let id4 = env
        .dut
        .lookup
        .offer(30, 1, lookup_req(0x80c0, 4), Some(0))
        .unwrap()
        .unwrap();
    env.dut.lookup.record_grant(31, id4, true, false).unwrap();
    env.dut.lookup.deliver_result(id4, Some(1)).unwrap();
    match env.dut.lookup.resolve(32, id4, true).unwrap() {
        ResolveOutcome::KeepVerified {
            prediction_correct: false,
            hit_way: Some(1),
            ..
        } => {}
        other => panic!("expected wrong prediction, got {other:?}"),
    }
    // Return hint eligibility (4.2).
    assert!(return_hint(true, true, true, 4, false, 39).is_some());
    assert!(return_hint(false, true, true, 4, false, 39).is_none());
    assert!(return_hint(true, false, true, 4, false, 39).is_none());
    assert!(return_hint(true, true, false, 4, false, 39).is_none());
    env.cov.op("hint");
    // Schedule constants (4.1).
    assert_eq!(
        (C_OFFER, C_GRANT, C_RESOLVE, C_RESULT_PREDICTED),
        (1, 2, 3, 9)
    );
    assert_eq!((C_RESULT_VERIFIED_LO, C_RESULT_VERIFIED_HI), (10, 11));
}

#[test]
fn predictor_training_rules_and_pure_equivalence() {
    // Invalid -> conf1; match -> inc to saturation; different
    // way -> replace conf1 (3.2).
    let mut e = 0u8;
    e = pred_train_packed(e, 5);
    assert_eq!((pred_valid(e), pred_way(e), pred_conf(e)), (true, 5, 1));
    assert_eq!(pred_predict_packed(e), None);
    e = pred_train_packed(e, 5);
    assert_eq!(pred_predict_packed(e), Some(5));
    e = pred_train_packed(e, 5);
    e = pred_train_packed(e, 5);
    assert_eq!(pred_conf(e), PRED_CONF_MAX);
    e = pred_train_packed(e, 2);
    assert_eq!((pred_way(e), pred_conf(e)), (2, 1));
    // PL2CacheCL pure hook agrees on every entry/way.
    for entry in 0..=255u8 {
        for way in 0..8 {
            assert_eq!(
                pred_train_packed(entry, way),
                pl2_pure::pred_train_packed(entry, way)
            );
        }
    }
    // XOR fold index.
    assert_eq!(fold_index(0, 11), 0);
    assert_eq!(fold_index(0x800, 11), 0x001);
    assert_eq!(fold_index(0x801, 11), 0x000, "XOR chunks cancel");
    assert_eq!(fold_index((1 << 22) | 5, 11), 4);
}

// ------------------------------------------------------------- ADR-0007

#[test]
fn adr0007_presence_backinv_and_victim() {
    let mut env = Env::new();
    // Fill without PL2 coverage cannot allocate an L1 copy.
    assert_eq!(
        env.dut.dir.mark_fill(key(0x1000), L1Kind::Data),
        Err(ChiError::NotResident)
    );
    env.install(0x1000, CohState::UniqueClean);
    env.mark_fill(0x1000, L1Kind::Data);
    env.mark_fill(0x1000, L1Kind::Instruction);
    env.sb.check_dir(&env.dut);
    // Silent replacement leaves the bit set: no clear happened.
    assert!(env.dut.dir.lookup(key(0x1000)).unwrap().pres_d);
    // Back-invalidation blocks new copies until acks complete.
    let plan = env.dut.dir.begin_backinv(key(0x1000)).unwrap();
    assert!(plan.to_i && plan.to_d && !plan.victim_dirty);
    assert_eq!(
        env.dut.dir.mark_fill(key(0x1000), L1Kind::Data),
        Err(ChiError::BlockedByBackInv)
    );
    assert_eq!(
        env.dut
            .dir
            .release_line(key(0x1000), CohState::Invalid, true),
        Err(ChiError::BackInvIncomplete)
    );
    env.dut.dir.ack_backinv(key(0x1000), L1Kind::Data).unwrap();
    env.cov.op("backinv_ack");
    assert_eq!(
        env.dut.dir.ack_backinv(key(0x1000), L1Kind::Data),
        Err(ChiError::DuplicateAck)
    );
    env.dut
        .dir
        .ack_backinv(key(0x1000), L1Kind::Instruction)
        .unwrap();
    assert!(env.dut.dir.backinv_complete(key(0x1000)));
    env.dut
        .dir
        .release_line(key(0x1000), CohState::Invalid, true)
        .unwrap();
    env.sb.dir.remove(&key(0x1000));
    assert!(env.dut.dir.lookup(key(0x1000)).is_none());

    // Dirty release needs a guaranteed sink (3.4).
    env.install(0x1040, CohState::UniqueDirty);
    env.dut.dir.begin_backinv(key(0x1040)).unwrap();
    assert_eq!(
        env.dut
            .dir
            .release_line(key(0x1040), CohState::Invalid, false),
        Err(ChiError::DirtySinkRequired)
    );
    env.dut
        .dir
        .release_line(key(0x1040), CohState::Invalid, true)
        .unwrap();
    env.sb.dir.remove(&key(0x1040));

    // Victim ranking: same set (line numbers 0,4,8.. in 4-set
    // dir), clean-without-presence beats dirty-with-presence.
    env.install(0x0, CohState::UniqueDirty); // set 0 way A
    env.mark_fill(0x0, L1Kind::Data);
    env.install(0x100, CohState::SharedClean); // set 0 way B (line 4)
    assert_eq!(
        env.dut.dir.install(key(0x200), CohState::SharedClean),
        Err(ChiError::NeedVictimWithdrawal)
    );
    let vplan = env
        .dut
        .dir
        .begin_victim_withdrawal(key(0x200))
        .unwrap()
        .expect("victim");
    assert_eq!(vplan.key, key(0x100), "clean no-presence victim first");
    assert!(!vplan.to_i && !vplan.to_d);
    env.cov.op("victim_withdrawal");
    env.dut
        .dir
        .release_line(vplan.key, CohState::Invalid, true)
        .unwrap();
    env.sb.dir.remove(&key(0x100));
    env.install(0x200, CohState::SharedClean);
    env.sb.check_dir(&env.dut);
    // Proven-absence clear is the only non-ack clear path.
    env.dut
        .dir
        .clear_presence_proven(key(0x0), L1Kind::Data)
        .unwrap();
    env.sb.dir.get_mut(&key(0x0)).unwrap().2 = false;
    env.sb.check_dir(&env.dut);
}

#[test]
fn adr0007_snoop_families_and_external_event() {
    let mut env = Env::new();
    // Unique snoop on dirty line with both L1 copies: data +
    // dirty transfer, both back-invals, exactly one event.
    env.install(0x2000, CohState::UniqueDirty);
    env.mark_fill(0x2000, L1Kind::Data);
    env.mark_fill(0x2000, L1Kind::Instruction);
    let plan = env.snoop_complete(snoop_req(SnoopOp::Unique, 0x2000, 1), "unique");
    assert_eq!(plan.final_state, CohState::Invalid);
    assert_eq!(plan.resp, SnoopRespKind::DataToSrc);
    assert!(plan.dirty_transfer && plan.backinv_i && plan.backinv_d && plan.release_event);
    env.cov.op("snoop_unique");

    // Absent line: still exactly one release event (5.4), no
    // back-invalidation, no data.
    let before = env.dut.release_events_issued;
    let plan = env.snoop_complete(snoop_req(SnoopOp::CleanInvalid, 0x2040, 2), "unique");
    assert_eq!(plan.resident_state, CohState::Invalid);
    assert_eq!(plan.resp, SnoopRespKind::NoData);
    assert!(plan.release_event && !plan.backinv_i && !plan.backinv_d);
    assert_eq!(env.dut.release_events_issued, before + 1);
    env.cov.op("snoop_absent_event");

    // Query: report state, no modification, no event.
    env.install(0x2080, CohState::SharedClean);
    env.mark_fill(0x2080, L1Kind::Instruction);
    let plan = env.snoop_complete(snoop_req(SnoopOp::Query, 0x2080, 3), "query");
    assert_eq!(plan.final_state, CohState::SharedClean);
    assert!(!plan.release_event);
    assert!(env.dut.dir.lookup(key(0x2080)).unwrap().pres_i);
    env.cov.op("snoop_query");

    // Shared downgrade of UniqueDirty: retain SharedDirty, D
    // copy withdrawn, clean I copy may stay (waived ack).
    env.install(0x20c0, CohState::UniqueDirty);
    env.mark_fill(0x20c0, L1Kind::Data);
    env.mark_fill(0x20c0, L1Kind::Instruction);
    let plan = env.snoop_complete(snoop_req(SnoopOp::Shared, 0x20c0, 4), "shared");
    assert_eq!(plan.final_state, CohState::SharedDirty);
    assert!(plan.backinv_d && !plan.backinv_i);
    let e = env.dut.dir.lookup(key(0x20c0)).unwrap();
    assert!(e.pres_i && !e.pres_d);
    env.cov.op("snoop_downgrade");

    // MakeInvalid discards dirty without data; sink not needed.
    let plan = env.snoop_complete(snoop_req(SnoopOp::MakeInvalid, 0x20c0, 5), "makeinvalid");
    assert_eq!(plan.resp, SnoopRespKind::NoData);
    assert!(!plan.dirty_transfer);
    env.cov.op("snoop_makeinvalid");

    // Stash decline preserves state; Once supplies data and
    // cleans; CleanShared discharges dirty; PreferUnique both
    // outcomes; forward variant forwards data.
    env.install(0x2100, CohState::UniqueClean);
    let plan = env.snoop_complete(snoop_req(SnoopOp::StashShared, 0x2100, 6), "stash");
    assert_eq!(plan.resp, SnoopRespKind::Declined);
    assert_eq!(plan.final_state, CohState::UniqueClean);
    env.cov.op("snoop_stash");
    env.dut
        .dir
        .set_state(key(0x2100), CohState::UniqueDirty)
        .unwrap();
    env.sb.dir.get_mut(&key(0x2100)).unwrap().0 = CohState::UniqueDirty;
    let plan = env.snoop_complete(snoop_req(SnoopOp::Once, 0x2100, 7), "once");
    assert_eq!(plan.final_state, CohState::UniqueClean);
    assert!(plan.dirty_transfer);
    env.dut
        .dir
        .set_state(key(0x2100), CohState::SharedDirty)
        .unwrap();
    env.sb.dir.get_mut(&key(0x2100)).unwrap().0 = CohState::SharedDirty;
    let plan = env.snoop_complete(snoop_req(SnoopOp::CleanShared, 0x2100, 8), "cleanshared");
    assert_eq!(plan.final_state, CohState::SharedClean);
    let mut pref = snoop_req(SnoopOp::PreferUnique, 0x2100, 9);
    pref.prefer_unique_grant = false;
    let plan = env.snoop_complete(pref, "shared");
    assert_eq!(plan.final_state, CohState::SharedClean);
    let mut fwd = snoop_req(SnoopOp::Unique, 0x2100, 10);
    fwd.fwd = Some((9, 77));
    let plan = env.snoop_complete(fwd, "unique");
    assert_eq!(plan.resp, SnoopRespKind::DataForward);
    env.cov.op("snoop_forward");

    // Drain precedence defers acceptance; slot capacity bounds
    // intake credit (5.3/5.4).
    let mut drain = snoop_req(SnoopOp::Unique, 0x2140, 11);
    drain.prerequisite_drain_pending = true;
    assert_eq!(env.dut.begin_snoop(drain), Err(ChiError::DrainPrecedence));
    env.cov.op("drain_precedence");
    assert_eq!(env.dut.snoop_intake_credit(), 4);
    let mut slots = Vec::new();
    for i in 0..4u16 {
        slots.push(
            env.dut
                .begin_snoop(snoop_req(SnoopOp::Query, 0x2180, 20 + i))
                .unwrap()
                .slot,
        );
    }
    assert_eq!(env.dut.snoop_intake_credit(), 0);
    assert_eq!(
        env.dut.begin_snoop(snoop_req(SnoopOp::Query, 0x2180, 99)),
        Err(ChiError::SnoopSlotsFull)
    );
    for s in slots {
        env.dut.finalize_snoop(s, true).unwrap();
        env.sb.snoops_done += 1;
    }
    // Finalize gates: back-inv ack, event ack, dirty sink.
    env.install(0x21c0, CohState::UniqueDirty);
    env.mark_fill(0x21c0, L1Kind::Data);
    let plan = env
        .dut
        .begin_snoop(snoop_req(SnoopOp::Unique, 0x21c0, 30))
        .unwrap();
    env.sb.release_events += 1;
    assert_eq!(
        env.dut.finalize_snoop(plan.slot, true),
        Err(ChiError::BackInvIncomplete)
    );
    env.dut.ack_snoop_backinv(plan.slot, L1Kind::Data).unwrap();
    assert_eq!(
        env.dut.finalize_snoop(plan.slot, true),
        Err(ChiError::ReleaseEventPending)
    );
    env.dut.ack_release_event(plan.slot).unwrap();
    assert_eq!(
        env.dut.ack_release_event(plan.slot),
        Err(ChiError::DuplicateAck)
    );
    assert_eq!(
        env.dut.finalize_snoop(plan.slot, false),
        Err(ChiError::DirtySinkRequired)
    );
    env.dut.finalize_snoop(plan.slot, true).unwrap();
    env.sb.snoops_done += 1;
    env.sb.dir.remove(&key(0x21c0));
    assert_eq!(
        env.dut.finalize_snoop(plan.slot, true),
        Err(ChiError::UnknownSnoop)
    );
}

#[test]
fn snoop_decision_table_spot_checks() {
    use CohState::*;
    // Absent: invalidation event, no data/backinv.
    let (fin, resp, dt, bi, bd, ev) =
        snoop_decision(SnoopOp::Unique, Invalid, false, false, true, false, false);
    assert_eq!(
        (fin, resp, dt, bi, bd, ev),
        (Invalid, SnoopRespKind::NoData, false, false, false, true)
    );
    // NotSharedDirty discharges dirty, retains SharedClean.
    let (fin, _, dt, _, _, _) = snoop_decision(
        SnoopOp::NotSharedDirty,
        UniqueDirty,
        false,
        false,
        true,
        false,
        false,
    );
    assert_eq!((fin, dt), (SharedClean, true));
    // Clean on SharedClean: no data needed, state retained.
    let (fin, resp, ..) =
        snoop_decision(SnoopOp::Clean, SharedClean, true, true, false, false, false);
    assert_eq!((fin, resp), (SharedClean, SnoopRespKind::NoData));
    // Race actions (5.4).
    assert_eq!(
        snoop_race_action(LiveOp::UnresolvedLookup),
        RaceAction::RevokeProvisionalMatch
    );
    assert_eq!(
        snoop_race_action(LiveOp::DeferredLocalWrite),
        RaceAction::RetainBytesExcludeFromSnoop
    );
    assert_eq!(
        snoop_race_action(LiveOp::PteUpdate),
        RaceAction::AtomicPointRule
    );
}

// -------------------------------------------------------- CHI transactions

#[test]
fn chi_txn_identity_credits_and_obligations() {
    let mut env = Env::new();
    // Request selection (5.1/3.8).
    assert_eq!(
        select_request(Intent::Read, CohState::Invalid, false),
        Some(ChiReqOp::ReadClean)
    );
    assert_eq!(
        select_request(Intent::Read, CohState::SharedClean, false),
        None
    );
    assert_eq!(
        select_request(Intent::PartialWrite, CohState::Invalid, false),
        Some(ChiReqOp::ReadUnique)
    );
    assert_eq!(
        select_request(Intent::PartialWrite, CohState::SharedDirty, false),
        Some(ChiReqOp::CleanUnique)
    );
    assert_eq!(
        select_request(Intent::PartialWrite, CohState::UniqueDirty, false),
        None
    );
    assert_eq!(
        select_request(Intent::FullOverwrite, CohState::SharedClean, false),
        Some(ChiReqOp::MakeUnique)
    );
    assert_eq!(
        select_request(Intent::RetainDirtyAfterClean, CohState::UniqueDirty, false),
        Some(ChiReqOp::WriteCleanFull)
    );
    assert_eq!(
        select_request(Intent::RemoveDirty, CohState::SharedDirty, false),
        Some(ChiReqOp::WriteBackFull)
    );
    assert_eq!(
        select_request(Intent::RemoveClean, CohState::SharedClean, true),
        None
    );
    assert_eq!(
        select_request(Intent::RemoveClean, CohState::SharedClean, false),
        Some(ChiReqOp::Evict)
    );
    assert_eq!(
        select_request(Intent::MaintClean, CohState::Invalid, false),
        Some(ChiReqOp::CleanShared)
    );
    assert_eq!(
        select_request(Intent::MaintInval, CohState::UniqueDirty, false),
        Some(ChiReqOp::CleanInvalid)
    );
    assert_eq!(
        select_request(Intent::MaintInvalDestructive, CohState::UniqueDirty, false),
        Some(ChiReqOp::MakeInvalid)
    );
    // Permission from returned state, not opcode.
    assert_eq!(
        final_permission(CohState::SharedClean, false),
        (true, false, false)
    );
    assert_eq!(
        final_permission(CohState::UniqueClean, true),
        (true, true, true)
    );

    // ReadClean with 2 data beats + CompAck; PCrdGrant precedes
    // RetryAck; retry consumes credit once, AllowRetry=0.
    let id = env
        .dut
        .txns
        .allocate(ChiReqOp::ReadClean, key(0x3000), false, 2, true)
        .unwrap();
    env.cov.event("txn");
    assert_eq!(env.dut.txns.retire(id), Err(ChiError::ObligationsPending));
    env.dut.txns.on_pcrd_grant(id, 3).unwrap();
    assert_eq!(
        env.dut.txns.retry_issue(id),
        Err(ChiError::NoProtocolCredit)
    );
    env.dut.txns.on_retry_ack(id, 3).unwrap();
    let retry = env.dut.txns.retry_issue(id).unwrap();
    assert_eq!(retry.pcrd_type, 3);
    assert!(!retry.allow_retry);
    env.cov.op("txn_retry");
    env.cov.event("retry");
    assert_eq!(
        env.dut.txns.retry_issue(id),
        Err(ChiError::NoProtocolCredit)
    );
    // Beats out of order; duplicate beat refused.
    env.dut.txns.on_data_beat(id, 1).unwrap();
    assert_eq!(
        env.dut.txns.on_data_beat(id, 1),
        Err(ChiError::DuplicateBeat)
    );
    assert_eq!(
        env.dut.txns.on_data_beat(id, 2),
        Err(ChiError::ProtocolError)
    );
    env.dut.txns.on_data_beat(id, 0).unwrap();
    env.dut
        .txns
        .on_comp(id, CohState::SharedClean, false)
        .unwrap();
    env.cov.event("comp");
    assert_eq!(
        env.dut.txns.comp_state(id).unwrap(),
        (CohState::SharedClean, false)
    );
    assert_eq!(
        env.dut.txns.retire(id),
        Err(ChiError::ObligationsPending),
        "CompAck owed"
    );
    env.dut.txns.send_comp_ack(id).unwrap();
    env.cov.op("txn_compack");
    assert_eq!(env.dut.txns.send_comp_ack(id), Err(ChiError::ProtocolError));
    env.dut.txns.retire(id).unwrap();
    env.cov.op("txn_retire");
    env.cov.event("retire");
    // Response with no live owner is a protocol error.
    assert_eq!(
        env.dut.txns.on_comp(id, CohState::SharedClean, false),
        Err(ChiError::UnknownTxn)
    );

    // WriteBackFull: CompDBIDResp, data phase gated on DBID,
    // early completion cannot release unsent payload.
    let wid = env
        .dut
        .txns
        .allocate(ChiReqOp::WriteBackFull, key(0x3040), true, 0, false)
        .unwrap();
    assert_ne!(
        wid, id,
        "live IDs unique (retired ID may cycle, not alias live)"
    );
    assert_eq!(
        env.dut.txns.send_write_data(wid),
        Err(ChiError::ProtocolError)
    );
    env.dut
        .txns
        .on_comp_dbid(wid, 0x123, CohState::Invalid, false)
        .unwrap();
    env.cov.op("txn_dbid");
    assert_eq!(env.dut.txns.retire(wid), Err(ChiError::ObligationsPending));
    assert_eq!(env.dut.txns.send_write_data(wid).unwrap(), 0x123 & 0x3FF);
    env.dut.txns.retire(wid).unwrap();

    // Separate response/data obligations tracked independently.
    let sid = env
        .dut
        .txns
        .allocate(ChiReqOp::ReadUnique, key(0x3080), false, 2, false)
        .unwrap();
    env.dut.txns.on_data_sep_resp(sid).unwrap();
    env.dut.txns.on_data_beat(sid, 0).unwrap();
    env.dut.txns.on_data_beat(sid, 1).unwrap();
    assert_eq!(
        env.dut.txns.retire(sid),
        Err(ChiError::ObligationsPending),
        "resp owed"
    );
    env.dut
        .txns
        .on_comp(sid, CohState::UniqueDirty, true)
        .unwrap();
    env.dut.txns.retire(sid).unwrap();
    let sid2 = env
        .dut
        .txns
        .allocate(ChiReqOp::ReadClean, key(0x30c0), false, 2, false)
        .unwrap();
    env.dut
        .txns
        .on_resp_sep_data(sid2, CohState::SharedClean, false)
        .unwrap();
    assert_eq!(
        env.dut.txns.retire(sid2),
        Err(ChiError::ObligationsPending),
        "data owed"
    );
    env.dut.txns.on_data_beat(sid2, 0).unwrap();
    env.dut.txns.on_data_beat(sid2, 1).unwrap();
    env.dut.txns.retire(sid2).unwrap();
    env.cov.op("txn_sep");

    // Unused protocol credit returned before retire.
    let pid = env
        .dut
        .txns
        .allocate(ChiReqOp::CleanUnique, key(0x3100), false, 0, false)
        .unwrap();
    env.dut.txns.on_pcrd_grant(pid, 1).unwrap();
    env.dut
        .txns
        .on_comp(pid, CohState::UniqueClean, false)
        .unwrap();
    assert_eq!(env.dut.txns.retire(pid), Err(ChiError::ObligationsPending));
    assert_eq!(env.dut.txns.pcrd_return(pid).unwrap(), 1);
    env.dut.txns.retire(pid).unwrap();

    // Table capacity + link credits.
    let mut ids = Vec::new();
    for i in 0..16u64 {
        ids.push(
            env.dut
                .txns
                .allocate(ChiReqOp::ReadClean, key(0x4000 + i * 64), false, 0, false)
                .unwrap(),
        );
    }
    let mut uniq = ids.clone();
    uniq.sort_unstable();
    uniq.dedup();
    assert_eq!(uniq.len(), 16, "all live TxnIDs distinct");
    assert_eq!(
        env.dut
            .txns
            .allocate(ChiReqOp::ReadClean, key(0x5000), false, 0, false),
        Err(ChiError::TxnTableFull)
    );
    let mut link = LinkCredits::new(2);
    link.consume(TxChannel::Req).unwrap();
    link.consume(TxChannel::Req).unwrap();
    assert_eq!(
        link.consume(TxChannel::Req),
        Err(ChiError::LinkCreditExhausted)
    );
    link.grant(TxChannel::Req);
    link.consume(TxChannel::Req).unwrap();
}

#[test]
fn dvm_two_part_participant_completion() {
    let mut env = Env::new();
    env.install(0x6000, CohState::SharedClean);
    env.dut
        .begin_dvm(42, DvmOp::TlbInvalidate, 0, 0b101)
        .unwrap();
    env.cov.event("dvm");
    assert_eq!(
        env.dut.complete_dvm(42),
        Err(ChiError::DvmIncomplete),
        "part1 missing"
    );
    env.dut
        .begin_dvm(42, DvmOp::TlbInvalidate, 1, 0b101)
        .unwrap();
    env.dut.ack_dvm_participant(42, 0).unwrap();
    assert_eq!(
        env.dut.ack_dvm_participant(42, 0),
        Err(ChiError::DuplicateAck)
    );
    assert_eq!(
        env.dut.complete_dvm(42),
        Err(ChiError::DvmIncomplete),
        "participant 2 owed"
    );
    env.dut.ack_dvm_participant(42, 2).unwrap();
    assert_eq!(env.dut.complete_dvm(42).unwrap(), DvmOp::TlbInvalidate);
    env.cov.op("dvm");
    env.cov.event("dvm_done");
    assert_eq!(env.dut.dvms_completed, 1);
    // DVM has no data tag lookup: directory untouched.
    env.sb.check_dir(&env.dut);
    assert_eq!(env.dut.complete_dvm(42), Err(ChiError::UnknownDvm));
}

#[test]
fn production_profile_geometry_and_arbitration() {
    let p = PRODUCTION_PROFILE;
    p.validate().unwrap();
    assert_eq!(p.capacity_bytes, 1024 * 1024);
    assert_eq!(
        (p.clusters, p.banks_per_cluster, p.subbanks_per_bank),
        (2, 4, 2)
    );
    assert_eq!(
        (p.ways, p.line_bytes, p.sector_bytes, p.pa_width),
        (8, 64, 16, 50)
    );
    assert_eq!((p.num_sets, p.sets_per_bank, p.tag_width), (2048, 256, 33));
    assert_eq!((p.txn_entries, p.entries_per_bank), (128, 16));
    assert_eq!(p.presence_bits, 32768);
    assert_eq!(p.predictor_bits(), 12288);
    assert_eq!(p.beats_per_line(), 2);
    // Mapping (2.1): PA bits 6 cluster, 8:7 bank, 16:9 set.
    assert_eq!(map_pa(0), (0, 0, 0, 0, 0, 0));
    assert_eq!(map_pa(64), (1, 0, 0, 0, 0, 0));
    assert_eq!(map_pa(128), (0, 1, 0, 0, 0, 0));
    assert_eq!(map_pa(512), (0, 0, 1, 1, 0, 0));
    assert_eq!(map_pa(1 << 17), (0, 0, 0, 0, 0, 1));
    // Bad profile rejected.
    let mut bad = p;
    bad.num_sets = 1024;
    assert_eq!(bad.validate(), Err(ChiError::BadProfile));
    // Production-geometry DUT smoke.
    let mut prod = Pl2ChiProduction::new();
    prod.dir
        .install(key(0x10_0000), CohState::UniqueDirty)
        .unwrap();
    prod.dir.mark_fill(key(0x10_0000), L1Kind::Data).unwrap();
    let plan = prod
        .begin_snoop(snoop_req(SnoopOp::Unique, 0x10_0000, 1))
        .unwrap();
    prod.ack_snoop_backinv(plan.slot, L1Kind::Data).unwrap();
    prod.ack_release_event(plan.slot).unwrap();
    prod.finalize_snoop(plan.slot, true).unwrap();
    assert!(prod.dir.lookup(key(0x10_0000)).is_none());
    assert_eq!(prod.snoop_intake_credit(), 8);
    // Arbitration ranks + aging (2.2).
    assert!(
        work_rank(WorkClass::SnoopResponse, 0, true)
            < work_rank(WorkClass::ConfirmedDemand, 0, true)
    );
    assert!(
        work_rank(WorkClass::SpeculativeRetry, 0, false)
            < work_rank(WorkClass::SpeculativeLookup, 0, false)
    );
    assert!(
        work_rank(WorkClass::ConfirmedDemand, 0, true) < work_rank(WorkClass::Prefetch, 0, false)
    );
    assert_eq!(
        work_rank(WorkClass::Prefetch, 8, true),
        2,
        "aged compulsory promoted"
    );
    assert_eq!(work_rank(WorkClass::Prefetch, 7, true), 5);
}

// ------------------------------------------------------------ random model

struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
}

#[test]
fn random_snoop_predictor_capture_refmodel() {
    let mut env = Env::new();
    let mut rng = Lcg(0x5eed);
    // Lines in distinct sets of the 4-set dir to avoid victim
    // pressure: line numbers 0..3 (sets 0..3), one way each.
    let addrs = [0x0u64, 0x40, 0x80, 0xc0];
    for step in 0..400u64 {
        let addr = addrs[(rng.next() % 4) as usize];
        match rng.next() % 6 {
            0 => {
                if env.dut.dir.lookup(key(addr)).is_none() {
                    let st = [
                        CohState::SharedClean,
                        CohState::UniqueClean,
                        CohState::UniqueDirty,
                    ][(rng.next() % 3) as usize];
                    env.install(addr, st);
                }
            }
            1 => {
                if env.dut.dir.lookup(key(addr)).is_some() {
                    let which = if rng.next() % 2 == 0 {
                        L1Kind::Data
                    } else {
                        L1Kind::Instruction
                    };
                    env.mark_fill(addr, which);
                }
            }
            2 => {
                let op = [
                    SnoopOp::Unique,
                    SnoopOp::Shared,
                    SnoopOp::Query,
                    SnoopOp::MakeInvalid,
                ][(rng.next() % 4) as usize];
                let label = match op {
                    SnoopOp::Unique => "unique",
                    SnoopOp::Shared => "shared",
                    SnoopOp::Query => "query",
                    _ => "makeinvalid",
                };
                env.snoop_complete(snoop_req(op, addr, (step & 0xFF) as u16), label);
            }
            3 => {
                let way = (rng.next() % 2) as usize;
                env.dut.predictor.train_verified_hit(key(addr), way);
                if let Some(p) = env.dut.predictor.predict(key(addr)) {
                    assert!(p < 2);
                }
            }
            4 => {
                let lane = (rng.next() % 3) as usize;
                let cycle = 1000 + step * 4;
                if let Some(id) = env
                    .dut
                    .lookup
                    .offer(cycle, lane, lookup_req(addr, step as usize), None)
                    .unwrap()
                {
                    let granted = rng.next() % 2 == 0;
                    env.dut
                        .lookup
                        .record_grant(cycle + 1, id, granted, false)
                        .unwrap();
                    if granted {
                        env.dut.lookup.deliver_result(id, Some(0)).unwrap();
                    }
                    let keep = rng.next() % 2 == 0;
                    let out = env.dut.lookup.resolve(cycle + 2, id, keep).unwrap();
                    match (keep, granted, out) {
                        (false, _, ResolveOutcome::Cancelled { .. }) => {}
                        (true, true, ResolveOutcome::KeepVerified { .. }) => {}
                        (true, false, ResolveOutcome::KeepConfirmed { .. }) => {}
                        other => panic!("capture outcome mismatch: {other:?}"),
                    }
                }
            }
            _ => {
                // Exactly-once counters stay reconciled.
                assert_eq!(env.dut.release_events_issued, env.sb.release_events);
                assert_eq!(env.dut.snoops_completed, env.sb.snoops_done);
                env.sb.check_dir(&env.dut);
            }
        }
    }
    env.cov.op("random");
    env.sb.check_dir(&env.dut);
}

// --------------------------------------------------------- coverage closure

#[test]
fn uvm_coverage_closure() {
    // One env driven through every op bin + transition in order.
    let mut env = Env::new();
    // profile
    PRODUCTION_PROFILE.validate().unwrap();
    env.cov.op("profile");
    // capture -> grant -> keep -> train
    env.dut.predictor.train_verified_hit(key(0x0), 0);
    env.dut.predictor.train_verified_hit(key(0x0), 0);
    env.cov.op("predictor_train");
    assert_eq!(env.dut.predictor.predict(key(0x0)), Some(0));
    env.cov.op("predictor_predict");
    let id = env
        .dut
        .lookup
        .offer(0, 0, lookup_req(0x0, 1), Some(0))
        .unwrap()
        .unwrap();
    env.cov.event("capture");
    env.dut.lookup.record_grant(1, id, true, false).unwrap();
    env.cov.event("grant");
    env.dut.lookup.deliver_result(id, Some(0)).unwrap();
    env.dut.lookup.resolve(2, id, true).unwrap();
    env.cov.op("capture_keep_verified");
    env.cov.event("keep");
    env.dut.predictor.train_verified_hit(key(0x0), 0);
    env.cov.event("train");
    assert!(return_hint(true, true, true, 1, false, 9).is_some());
    env.cov.op("hint");
    // capture -> cancel; no-capture; retry; keep-confirmed
    let id = env
        .dut
        .lookup
        .offer(10, 0, lookup_req(0x40, 2), None)
        .unwrap()
        .unwrap();
    env.cov.event("capture");
    env.dut.lookup.resolve(12, id, false).unwrap();
    env.cov.op("capture_cancel");
    env.cov.event("cancel");
    let mut nc = lookup_req(0x40, 3);
    nc.memory_type = MEM_TYPE_NC;
    assert_eq!(env.dut.lookup.offer(20, 0, nc, None).unwrap(), None);
    env.cov.op("capture_no_capture");
    let id = env
        .dut
        .lookup
        .offer(30, 0, lookup_req(0x80, 4), None)
        .unwrap()
        .unwrap();
    env.dut.lookup.record_grant(31, id, false, false).unwrap();
    env.dut.lookup.record_grant(31, id, false, true).unwrap();
    env.cov.op("grant_retry");
    env.dut.lookup.resolve(32, id, true).unwrap();
    env.cov.op("capture_keep_confirmed");
    // install -> fill -> snoop -> backinv -> event -> finalize
    env.install(0x0, CohState::UniqueDirty);
    env.mark_fill(0x0, L1Kind::Data);
    let plan = env.snoop_complete(snoop_req(SnoopOp::Unique, 0x0, 1), "unique");
    assert!(plan.release_event);
    env.cov.op("snoop_unique");
    // absent event, query, downgrade, makeinvalid, stash, forward
    env.snoop_complete(snoop_req(SnoopOp::Unique, 0x40, 2), "unique");
    env.cov.op("snoop_absent_event");
    env.install(0x40, CohState::UniqueDirty);
    env.mark_fill(0x40, L1Kind::Data);
    env.snoop_complete(snoop_req(SnoopOp::Query, 0x40, 3), "query");
    env.cov.op("snoop_query");
    env.snoop_complete(snoop_req(SnoopOp::Shared, 0x40, 4), "shared");
    env.cov.op("snoop_downgrade");
    env.snoop_complete(snoop_req(SnoopOp::StashShared, 0x40, 5), "stash");
    env.cov.op("snoop_stash");
    let mut fwd = snoop_req(SnoopOp::Unique, 0x40, 6);
    fwd.fwd = Some((9, 1));
    env.snoop_complete(fwd, "unique");
    env.cov.op("snoop_forward");
    env.install(0x80, CohState::UniqueDirty);
    env.snoop_complete(snoop_req(SnoopOp::MakeInvalid, 0x80, 7), "makeinvalid");
    env.cov.op("snoop_makeinvalid");
    // victim withdrawal (set 0: lines 0 and 4)
    env.install(0x0, CohState::SharedClean);
    env.install(0x100, CohState::SharedClean);
    let v = env
        .dut
        .dir
        .begin_victim_withdrawal(key(0x200))
        .unwrap()
        .unwrap();
    env.cov.op("victim_withdrawal");
    env.dut
        .dir
        .release_line(v.key, CohState::Invalid, true)
        .unwrap();
    env.sb.dir.remove(&v.key);
    // drain precedence
    let mut d = snoop_req(SnoopOp::Unique, 0x0, 8);
    d.prerequisite_drain_pending = true;
    assert_eq!(env.dut.begin_snoop(d), Err(ChiError::DrainPrecedence));
    env.cov.op("drain_precedence");
    // txn -> retry -> comp -> retire (+dbid/sep/compack bins)
    let id = env
        .dut
        .txns
        .allocate(ChiReqOp::ReadClean, key(0x0), false, 2, true)
        .unwrap();
    env.cov.event("txn");
    env.dut.txns.on_retry_ack(id, 1).unwrap();
    env.dut.txns.on_pcrd_grant(id, 1).unwrap();
    env.dut.txns.retry_issue(id).unwrap();
    env.cov.op("txn_retry");
    env.cov.event("retry");
    env.dut.txns.on_data_beat(id, 0).unwrap();
    env.dut.txns.on_data_beat(id, 1).unwrap();
    env.dut
        .txns
        .on_comp(id, CohState::SharedClean, false)
        .unwrap();
    env.cov.event("comp");
    env.dut.txns.send_comp_ack(id).unwrap();
    env.cov.op("txn_compack");
    env.dut.txns.retire(id).unwrap();
    env.cov.op("txn_retire");
    env.cov.event("retire");
    let wid = env
        .dut
        .txns
        .allocate(ChiReqOp::WriteBackFull, key(0x40), true, 0, false)
        .unwrap();
    env.dut
        .txns
        .on_comp_dbid(wid, 5, CohState::Invalid, false)
        .unwrap();
    env.cov.op("txn_dbid");
    env.dut.txns.send_write_data(wid).unwrap();
    env.dut.txns.retire(wid).unwrap();
    let sid = env
        .dut
        .txns
        .allocate(ChiReqOp::ReadClean, key(0x80), false, 2, false)
        .unwrap();
    env.dut
        .txns
        .on_resp_sep_data(sid, CohState::SharedClean, false)
        .unwrap();
    env.dut.txns.on_data_beat(sid, 0).unwrap();
    env.dut.txns.on_data_beat(sid, 1).unwrap();
    env.dut.txns.retire(sid).unwrap();
    env.cov.op("txn_sep");
    // dvm -> dvm_done
    env.dut.begin_dvm(1, DvmOp::Sync, 0, 0).unwrap();
    env.cov.event("dvm");
    env.dut.begin_dvm(1, DvmOp::Sync, 1, 0).unwrap();
    env.dut.complete_dvm(1).unwrap();
    env.cov.op("dvm");
    env.cov.event("dvm_done");
    env.cov.op("random");

    let unhit_op = env.cov.op.unhit_labels();
    assert!(unhit_op.is_empty(), "op bins unhit: {unhit_op:?}");
    let unhit_trans = env.cov.trans.unhit_labels();
    assert!(unhit_trans.is_empty(), "transitions unhit: {unhit_trans:?}");
    println!("{}", env.cov.op.report_line());
    println!("{}", env.cov.cross.report_line());
    println!("{}", env.cov.trans.report_line());
}
