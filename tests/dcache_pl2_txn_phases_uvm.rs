//! UVM-style verification of stored PL2 transaction phases
//! (PL2 spec 3.3/3.4/3.10): the local phase is a stored
//! per-entry field read by the issue/install/retirement
//! scheduler, not derived from the fill-data substate.
//! FREE->SELECT on a confirmed miss, SELECT->READY when
//! section 3.3 permits issue, READY->ACTIVE on the send
//! (same cycle when uncontested, stored across cycles
//! while the send is withheld), READY->SELECT on a lost
//! precondition, ACTIVE->SETTLE on the install decision
//! or a terminal failure, SETTLE->REPLAY on a lost
//! reservation with work unresolved, REPLAY->SELECT with
//! protected priority preserving waiter identity exactly
//! once and clearing the old CHI identity, and
//! SETTLE->RETIRE->FREE with slot reuse. Coverage bins
//! are sampled from monitor-observed transfers, DUT phase
//! peeks and phase-transition probe counters only.

use nova::cl::pl2_cache::{
    bind_pl2_service_sink, PL2CacheCL, PL2ServiceSinkCL, PrefetchReq, CLS_STORE,
    PF_ATTR_CACHEABLE, PF_DEST_PL2, TXN_PHASE_ACTIVE, TXN_PHASE_FREE, TXN_PHASE_READY,
    TXN_PHASE_REPLAY, TXN_PHASE_RETIRE, TXN_PHASE_SELECT, TXN_PHASE_SETTLE,
};
use nova::cl::pl2_chi::CohState;
use nova::cl::types::{
    CacheCtrlAck, CacheLineBytes, L1DPL2LoadReq, L1DPL2LoadResp, L1DPL2StoreReq,
    L1DPL2StoreResp, PL2MemReq, PL2MemResp, PL2RefillPush, CACHE_LINE_ZERO, CBO_NONE,
    DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO, L1D_PL2_STORE_REQ_EMPTY, MEM_TYPE_CACHEABLE,
    PL2_MEM_REQ_EMPTY, PL2_REFILL_PUSH_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim};
use std::collections::BTreeSet;

struct Cov(BTreeSet<&'static str>);
impl Cov {
    fn hit(&mut self, bin: &'static str) {
        self.0.insert(bin);
    }
    fn close(&self, bins: &[&'static str]) {
        for b in bins {
            assert!(self.0.contains(b), "coverage bin unhit: {b}");
        }
    }
}

macro_rules! sink {
    ($name:ident, $ty:ty, $empty:expr) => {
        #[cl_component]
        struct $name {
            #[state(default = false)]
            pub stall: bool,
            #[state(default = [$empty; 512])]
            pub items: [$ty; 512],
            #[state(default = 0)]
            pub len: usize,
            #[pending]
            pub q: PendingBatch<$ty, 64>,
        }
        impl $name {
            fn construct() -> Self {
                Self::cl_new()
            }
            #[allow(dead_code)]
            fn all(&self) -> Vec<$ty> {
                let mut out = self.items[..self.len].to_vec();
                out.extend_from_slice(self.q.as_slice());
                out
            }
        }
        #[cl_impl]
        impl $name {
            #[callee(rdy = !self.stall)]
            pub fn recv(&mut self, m: $ty) {
                self.q.push(m);
            }
            #[commit]
            pub fn commit(&mut self) {
                for m in self.q.drain() {
                    if self.len < 512 {
                        self.items[self.len] = m;
                        self.len += 1;
                    }
                }
            }
        }
    };
}

sink!(
    LoadRespSink,
    L1DPL2LoadResp,
    L1DPL2LoadResp {
        space: 0,
        tid: 0,
        idx: 0,
        is_frag1: false,
        data: 0,
        fault: 0,
        cflow_hint: 0,
        phys_addr: 0,
        size: 0,
        beat_data: DCACHE_BEAT_ZERO,
        bank_map: DCACHE_BANK_MAP_EMPTY,
        use_bank_map: false,
        exok: false
    }
);
sink!(
    StoreRespSink,
    L1DPL2StoreResp,
    L1DPL2StoreResp {
        tid: 0,
        idx: 0,
        is_frag1: false,
        fault: 0,
        exok: false
    }
);
sink!(PushSink, PL2RefillPush, PL2_REFILL_PUSH_EMPTY);
sink!(MemReqSink, PL2MemReq, PL2_MEM_REQ_EMPTY);
sink!(CtrlAckSink, CacheCtrlAck, CacheCtrlAck { tag: 0 });

type Dut<const A: usize> = PL2CacheCL<8, A, 16, 8, 4, 4, 8, 2, 4, 32, 2, 4, 1, 1, 1>;

/// Same-set line `k` (index 0 of 8 sets, tag k).
fn line(k: u64) -> u64 {
    k << 9
}

fn fill_data(addr: u64) -> CacheLineBytes {
    let mut d = CACHE_LINE_ZERO;
    d[0..8].copy_from_slice(&(addr | 0x5a).to_le_bytes());
    d[8] = 0xa5;
    d
}

/// Monitor peek of one live transaction entry: slot, stored
/// phase, protected flag, CHI identity and first waiter
/// identity/credit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EntryPeek {
    slot: usize,
    phase: u8,
    protected: bool,
    mem_id: u16,
    access_class: u8,
    pf_kind: u8,
    num_waiters: usize,
    waiter_idx: usize,
    waiter_tid: usize,
    waiter_order: u64,
    waiter_phys: u64,
    waiter_resp_issued: bool,
}

struct Rig<const A: usize> {
    sim: Sim,
    dut: CompHandle<Dut<A>>,
    load_resp: CompHandle<LoadRespSink>,
    push: CompHandle<PushSink>,
    mem_req: CompHandle<MemReqSink>,
    load_in: Caller<L1DPL2LoadReq, ()>,
    store_in: Caller<L1DPL2StoreReq, ()>,
    dpf_in: Caller<PrefetchReq, ()>,
    mem_resp_in: Caller<PL2MemResp, ()>,
    completed: Vec<usize>,
    next_idx: usize,
    cov: Cov,
}

impl<const A: usize> Rig<A> {
    fn new() -> Self {
        let mut sim = Sim::new();
        sim.set_sched_seed(7);
        let dut = sim.add_named("pl2", Dut::<A>::construct());
        let svc = sim.add_named("svc", PL2ServiceSinkCL::construct());
        bind_pl2_service_sink(&dut, &svc);
        let load_resp = sim.add_named("load_resp", LoadRespSink::construct());
        let store_resp = sim.add_named("store_resp", StoreRespSink::construct());
        let push = sim.add_named("push", PushSink::construct());
        let mem_req = sim.add_named("mem_req", MemReqSink::construct());
        let ack = sim.add_named("ack", CtrlAckSink::construct());
        {
            let mut d = dut.borrow_mut();
            bind(
                &mut d.l1d_pl2_load_resp,
                &load_resp,
                LoadRespSink::recv_ref(),
            );
            bind(
                &mut d.l1d_pl2_store_resp,
                &store_resp,
                StoreRespSink::recv_ref(),
            );
            bind(&mut d.pl2_refill_push, &push, PushSink::recv_ref());
            bind(&mut d.pl2_mem_req, &mem_req, MemReqSink::recv_ref());
            bind(&mut d.cache_ctrl_ack, &ack, CtrlAckSink::recv_ref());
        }
        let mut load_in = Caller::unbound();
        let mut store_in = Caller::unbound();
        let mut dpf_in = Caller::unbound();
        let mut mem_resp_in = Caller::unbound();
        bind(&mut load_in, &dut, Dut::<A>::l1d_pl2_load_req_ref());
        bind(&mut store_in, &dut, Dut::<A>::l1d_pl2_store_req_ref());
        bind(&mut dpf_in, &dut, Dut::<A>::dpf_req_ref());
        bind(&mut mem_resp_in, &dut, Dut::<A>::pl2_mem_resp_ref());
        sim.declare_external(&load_in);
        sim.declare_external(&store_in);
        sim.declare_external(&dpf_in);
        sim.declare_external(&mem_resp_in);
        sim.elaborate().expect("elaborate PL2");
        Rig {
            sim,
            dut,
            load_resp,
            push,
            mem_req,
            load_in,
            store_in,
            dpf_in,
            mem_resp_in,
            completed: Vec::new(),
            next_idx: 1,
            cov: Cov(BTreeSet::new()),
        }
    }

    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.sim.tick();
        }
    }

    fn load(&mut self, addr: u64, want_refill: bool) -> usize {
        let idx = self.next_idx;
        self.next_idx += 1;
        let li = self.load_in.clone();
        self.sim.tick_with(|| {
            li.call(L1DPL2LoadReq {
                space: 0,
                phys_addr: addr,
                size: 8,
                idx,
                memory_type: MEM_TYPE_CACHEABLE,
                want_refill,
                ..L1DPL2LoadReq::default()
            })
        });
        idx
    }

    fn store_drain(&mut self, addr: u64, mask: u64, byte: u8) {
        let mut data = CACHE_LINE_ZERO;
        for b in data.iter_mut() {
            *b = byte;
        }
        let si = self.store_in.clone();
        self.sim.tick_with(|| {
            si.call(L1DPL2StoreReq {
                space: 0,
                phys_addr: addr,
                size: 8,
                cbo_type: CBO_NONE,
                memory_type: MEM_TYPE_CACHEABLE,
                line_data: data,
                line_mask: mask,
                ..L1D_PL2_STORE_REQ_EMPTY
            })
        });
    }

    fn dpf(&mut self, addr: u64) {
        let di = self.dpf_in.clone();
        self.sim.tick_with(|| {
            di.call(PrefetchReq {
                space: 0,
                line_addr: addr,
                destination: PF_DEST_PL2,
                attributes: PF_ATTR_CACHEABLE,
                source_id: 3,
                epoch: 0,
            })
        });
    }

    fn mem_reqs(&self) -> Vec<PL2MemReq> {
        self.mem_req.borrow().all()
    }

    fn req_count(&self, addr: u64, is_write: bool) -> usize {
        self.mem_reqs()
            .iter()
            .filter(|r| r.paddr == addr && r.is_write == is_write)
            .count()
    }

    fn open_req(&self, addr: u64, is_write: bool) -> Option<(usize, PL2MemReq)> {
        self.mem_reqs()
            .into_iter()
            .enumerate()
            .find(|(i, r)| r.paddr == addr && r.is_write == is_write && !self.completed.contains(i))
    }

    fn wait_req(&mut self, addr: u64, is_write: bool) -> PL2MemReq {
        for _ in 0..60 {
            if let Some((_, r)) = self.open_req(addr, is_write) {
                // The request transfer is observed in the
                // issue tick; the DUT state commit lands
                // on the next tick.
                self.ticks(1);
                return r;
            }
            self.ticks(1);
        }
        panic!(
            "no mem req addr={addr:#x} write={is_write}: {:?}",
            self.mem_reqs()
        );
    }

    fn complete(&mut self, addr: u64, is_write: bool) {
        self.complete_err(addr, is_write, false);
    }

    fn complete_err(&mut self, addr: u64, is_write: bool, error: bool) {
        let (pos, req) = loop {
            if let Some(found) = self.open_req(addr, is_write) {
                break found;
            }
            self.ticks(1);
        };
        self.completed.push(pos);
        let mr = self.mem_resp_in.clone();
        self.sim.tick_with(|| {
            mr.call(PL2MemResp {
                id: req.id,
                data: fill_data(addr),
                error,
                exok: false,
            })
        });
        // Commit of the response tick lands next tick.
        self.ticks(1);
    }

    fn fill(&mut self, addr: u64) {
        self.load(addr, false);
        self.complete(addr, false);
        self.ticks(4);
        assert_ne!(
            self.dut.borrow().peek_coh_state(addr),
            CohState::Invalid,
            "fill installed {addr:#x}"
        );
    }

    fn resident(&self, addr: u64) -> CohState {
        self.dut.borrow().peek_coh_state(addr)
    }

    fn entry(&self, addr: u64) -> Option<EntryPeek> {
        let d = self.dut.borrow();
        d.state_mshr.iter().enumerate().find_map(|(slot, m)| {
            if m.valid && m.line_addr == addr {
                let w = m.waiters[0];
                Some(EntryPeek {
                    slot,
                    phase: m.phase,
                    protected: m.protected,
                    mem_id: m.mem_id,
                    access_class: m.access_class,
                    pf_kind: m.pf_kind,
                    num_waiters: m.num_waiters,
                    waiter_idx: w.idx,
                    waiter_tid: w.tid,
                    waiter_order: w.order,
                    waiter_phys: w.phys_addr,
                    waiter_resp_issued: w.resp_issued,
                })
            } else {
                None
            }
        })
    }

    fn phase(&self, addr: u64) -> Option<u8> {
        self.entry(addr).map(|e| e.phase)
    }

    fn slot_phase(&self, slot: usize) -> (bool, u8) {
        let d = self.dut.borrow();
        (d.state_mshr[slot].valid, d.state_mshr[slot].phase)
    }

    fn wait_phase(&mut self, addr: u64, phase: u8) -> EntryPeek {
        for _ in 0..60 {
            if let Some(e) = self.entry(addr) {
                if e.phase == phase {
                    return e;
                }
            }
            self.ticks(1);
        }
        panic!(
            "entry {addr:#x} never reached phase {phase}: {:?}",
            self.entry(addr)
        );
    }

    fn resp_count(&self, idx: usize) -> usize {
        self.load_resp
            .borrow()
            .all()
            .iter()
            .filter(|m| m.idx == idx)
            .count()
    }

    fn ready_count(&self) -> u64 {
        self.dut.borrow().state_txn_ready_count.get()
    }
    fn replay_count(&self) -> u64 {
        self.dut.borrow().state_txn_replay_count.get()
    }
    fn replay_select_count(&self) -> u64 {
        self.dut.borrow().state_txn_replay_select_count.get()
    }
}

#[test]
fn uncontested_ready_active_retire_free_reuse() {
    let mut r = Rig::<2>::new();
    // Hold the refill push so RETIRE is stored while the
    // push obligation discharges.
    r.push.borrow_mut().stall = true;
    let idx = r.load(line(1), true);
    // No stored READY on the uncontested path: the entry
    // runs SELECT->READY->ACTIVE in its issue cycle.
    let mut saw_ready_stored = false;
    for _ in 0..40 {
        if r.open_req(line(1), false).is_some() {
            break;
        }
        if r.phase(line(1)) == Some(TXN_PHASE_READY) {
            saw_ready_stored = true;
        }
        r.ticks(1);
    }
    assert!(!saw_ready_stored, "READY stored on uncontested issue");
    r.wait_req(line(1), false);
    let e = r.wait_phase(line(1), TXN_PHASE_ACTIVE);
    assert_eq!(e.waiter_idx, idx);
    assert_eq!(
        r.ready_count(),
        1,
        "exactly one SELECT->READY promotion, in the issue cycle"
    );
    r.cov.hit("same_cycle_select_ready_active");
    let slot = e.slot;

    r.complete(line(1), false);
    r.ticks(6);
    assert_ne!(r.resident(line(1)), CohState::Invalid, "installed");
    assert_eq!(r.resp_count(idx), 1, "waiter answered exactly once");
    let e = r.entry(line(1)).expect("entry retained for push");
    assert_eq!(e.phase, TXN_PHASE_RETIRE, "settled, push discharging");
    assert!(!e.protected);
    r.cov.hit("settle_retire_stored");

    r.push.borrow_mut().stall = false;
    r.ticks(6);
    assert_eq!(
        r.push
            .borrow()
            .all()
            .iter()
            .filter(|p| p.line_addr == line(1))
            .count(),
        1,
        "push delivered exactly once"
    );
    assert_eq!(
        r.slot_phase(slot),
        (false, TXN_PHASE_FREE),
        "RETIRE->FREE after discharge"
    );
    assert!(r.entry(line(1)).is_none());
    r.cov.hit("retire_free");

    // The freed slot is reused by the next confirmed miss.
    let idx2 = r.load(line(2), false);
    r.wait_req(line(2), false);
    let e2 = r.wait_phase(line(2), TXN_PHASE_ACTIVE);
    assert_eq!(e2.slot, slot, "FREE slot reused");
    assert_eq!(e2.waiter_idx, idx2);
    r.complete(line(2), false);
    r.ticks(6);
    assert_eq!(r.resp_count(idx2), 1);
    assert_eq!(r.slot_phase(slot), (false, TXN_PHASE_FREE));
    r.cov.hit("free_slot_reuse");
    r.cov.close(&[
        "same_cycle_select_ready_active",
        "settle_retire_stored",
        "retire_free",
        "free_slot_reuse",
    ]);
}

#[test]
fn ready_stored_lost_precondition_returns_select() {
    let mut r = Rig::<1>::new();
    r.fill(line(1));
    // Withhold every send: the hint acquisition is permitted
    // by section 3.3 (the only way is reservable) but cannot
    // send, so READY is stored.
    r.mem_req.borrow_mut().stall = true;
    let ready_before = r.ready_count();
    r.dpf(line(2));
    let pf = r.wait_phase(line(2), TXN_PHASE_READY);
    assert_ne!(pf.pf_kind, 0, "hint entry");
    assert_eq!(pf.num_waiters, 0, "optional entry, no waiter");
    assert_eq!(r.req_count(line(2), false), 0, "no send while stalled");
    assert_eq!(r.ready_count(), ready_before + 1);
    r.cov.hit("ready_stored");

    // A demand for the same set is selected ahead of the
    // hint and also stores READY; a second demand behind it
    // remains SELECT (not selected this cycle).
    let idx3 = r.load(line(3), false);
    let d3 = r.wait_phase(line(3), TXN_PHASE_READY);
    assert_eq!(d3.waiter_idx, idx3);
    assert_eq!(r.phase(line(2)), Some(TXN_PHASE_READY));
    let idx4 = r.load(line(4), false);
    r.ticks(4);
    assert_eq!(
        r.phase(line(4)),
        Some(TXN_PHASE_SELECT),
        "unselected demand stores SELECT"
    );
    r.cov.hit("select_stored");

    // Release the send path: the demand takes the only way.
    // The hint's precondition is now lost (a hint cannot
    // revoke a demand reservation), so READY->SELECT and
    // the hint does not issue.
    r.mem_req.borrow_mut().stall = false;
    r.wait_req(line(3), false);
    assert_eq!(r.phase(line(3)), Some(TXN_PHASE_ACTIVE));
    let pf = r.wait_phase(line(2), TXN_PHASE_SELECT);
    assert_ne!(pf.pf_kind, 0);
    assert_eq!(r.req_count(line(2), false), 0, "hint held in SELECT");
    r.cov.hit("ready_lost_precondition_select");

    // Demand work drains first; the hint then re-enters
    // READY and sends exactly once.
    r.complete(line(3), false);
    r.wait_req(line(4), false);
    assert_eq!(r.phase(line(4)), Some(TXN_PHASE_ACTIVE));
    r.complete(line(4), false);
    r.wait_req(line(2), false);
    assert_eq!(r.phase(line(2)), Some(TXN_PHASE_ACTIVE));
    assert_eq!(r.req_count(line(2), false), 1, "hint issued once");
    r.complete(line(2), false);
    r.ticks(8);
    assert_ne!(r.resident(line(2)), CohState::Invalid, "hint installed");
    assert_eq!(r.resp_count(idx3), 1);
    assert_eq!(r.resp_count(idx4), 1);
    assert!(r.entry(line(2)).is_none(), "hint entry retired to FREE");
    r.cov.hit("select_ready_active_after_loss");
    r.cov.close(&[
        "ready_stored",
        "select_stored",
        "ready_lost_precondition_select",
        "select_ready_active_after_loss",
    ]);
}

#[test]
fn replay_protected_preserves_waiter_exactly_once() {
    let mut r = Rig::<1>::new();
    r.fill(line(1));
    let idx = r.load(line(2), false);
    r.wait_req(line(2), false);
    let active = r.wait_phase(line(2), TXN_PHASE_ACTIVE);
    assert_eq!(active.waiter_idx, idx);
    assert_eq!(active.num_waiters, 1);

    // Dirty the reserved victim again: the install recheck
    // loses the reservation with the waiter unresolved.
    r.store_drain(line(1), u64::MAX, 0xaa);
    r.ticks(3);
    assert_eq!(r.resident(line(1)), CohState::UniqueDirty);
    let replay_before = r.replay_count();
    let select_before = r.replay_select_count();
    r.complete(line(2), false);

    let e = r.entry(line(2)).expect("replay entry retained");
    assert_eq!(e.phase, TXN_PHASE_REPLAY, "SETTLE->REPLAY stored");
    assert!(e.protected, "protected priority set");
    assert_eq!(e.mem_id, 0, "old CHI identity cleared");
    assert_eq!(e.slot, active.slot, "same entry");
    assert_eq!(e.num_waiters, 1, "no second waiter");
    assert_eq!(e.waiter_idx, active.waiter_idx, "waiter identity kept");
    assert_eq!(e.waiter_tid, active.waiter_tid);
    assert_eq!(e.waiter_order, active.waiter_order);
    assert_eq!(e.waiter_phys, active.waiter_phys);
    assert_eq!(r.replay_count(), replay_before + 1);
    assert_eq!(r.replay_select_count(), select_before);
    assert_ne!(r.resident(line(1)), CohState::Invalid, "victim retained");
    assert_eq!(r.resident(line(2)), CohState::Invalid, "no stale install");
    assert_eq!(r.req_count(line(2), false), 1, "no reissue");
    r.cov.hit("settle_replay_stored");

    // Protected re-SELECT secures the way and installs from
    // the fill sink; the waiter is answered exactly once
    // and the victim copyback owns the newest bytes.
    for _ in 0..40 {
        if r.resident(line(2)) != CohState::Invalid {
            break;
        }
        r.ticks(1);
    }
    assert_ne!(r.resident(line(2)), CohState::Invalid, "retry installed");
    assert_eq!(
        r.replay_select_count(),
        select_before + 1,
        "REPLAY->SELECT protected re-selection"
    );
    assert_eq!(r.req_count(line(2), false), 1, "still no reissue");
    r.ticks(6);
    assert_eq!(r.resp_count(idx), 1, "waiter answered exactly once");
    assert!(r.entry(line(2)).is_none(), "entry retired to FREE");
    let wb = r.wait_req(line(1), true);
    assert_eq!(wb.data[0], 0xaa, "copyback owns newest victim bytes");
    r.complete(line(1), true);
    r.ticks(4);
    r.cov.hit("replay_protected_reselect");
    r.cov.hit("waiter_exactly_once");
    r.cov.close(&[
        "settle_replay_stored",
        "replay_protected_reselect",
        "waiter_exactly_once",
    ]);
}

#[test]
fn settle_terminal_fault_retire_free_reuse() {
    let mut r = Rig::<2>::new();
    // Hold load responses so the fault settlement stores
    // RETIRE while the waiter discharge is withheld.
    r.load_resp.borrow_mut().stall = true;
    let idx = r.load(line(1), false);
    r.wait_req(line(1), false);
    let active = r.wait_phase(line(1), TXN_PHASE_ACTIVE);
    r.complete_err(line(1), false, true);
    let e = r.entry(line(1)).expect("fault entry retained");
    assert_eq!(
        e.phase, TXN_PHASE_RETIRE,
        "ACTIVE->SETTLE->RETIRE on terminal failure"
    );
    assert_eq!(e.waiter_idx, idx);
    assert!(!e.waiter_resp_issued, "result credit not yet spent");
    assert_eq!(r.resident(line(1)), CohState::Invalid, "fault installs nil");
    assert_eq!(r.resp_count(idx), 0);
    r.cov.hit("fault_settle_retire");

    r.load_resp.borrow_mut().stall = false;
    r.ticks(8);
    let resps: Vec<_> = r
        .load_resp
        .borrow()
        .all()
        .into_iter()
        .filter(|m| m.idx == idx)
        .collect();
    assert_eq!(resps.len(), 1, "fault answered exactly once");
    assert_ne!(resps[0].fault, 0, "fault status delivered");
    assert_eq!(
        r.slot_phase(active.slot),
        (false, TXN_PHASE_FREE),
        "RETIRE->FREE after fault discharge"
    );
    r.cov.hit("fault_retire_free");

    // A store acquisition reuses the slot and stores SELECT
    // or READY/ACTIVE by the same phase machinery.
    r.store_drain(line(2), 0xff, 0x77);
    r.wait_req(line(2), false);
    let e2 = r.wait_phase(line(2), TXN_PHASE_ACTIVE);
    assert_eq!(e2.slot, active.slot, "FREE slot reused by store");
    assert_eq!(e2.access_class, CLS_STORE);
    r.complete(line(2), false);
    r.ticks(8);
    assert_eq!(r.resident(line(2)), CohState::UniqueDirty);
    assert!(r.entry(line(2)).is_none());
    // The merged drain byte is resident.
    let idx2 = r.load(line(2), false);
    r.ticks(10);
    let resp = r
        .load_resp
        .borrow()
        .all()
        .into_iter()
        .find(|m| m.idx == idx2)
        .expect("hit response");
    assert_eq!(resp.data & 0xff, 0x77, "drained byte merged");
    assert_eq!(r.resp_count(idx2), 1);
    r.cov.hit("free_slot_reuse_store");
    r.cov.close(&[
        "fault_settle_retire",
        "fault_retire_free",
        "free_slot_reuse_store",
    ]);
}

#[test]
fn settle_stored_while_presence_withdraws() {
    let mut r = Rig::<1>::new();
    // Line 1 resident with an L1 copy (refill push).
    r.load(line(1), true);
    r.complete(line(1), false);
    r.ticks(6);
    assert_ne!(r.resident(line(1)), CohState::Invalid);
    // Line 2 fill lands; installation waits for the L1
    // withdrawal acknowledgment with its reservation
    // intact, so SETTLE is the stored phase (not REPLAY).
    let idx = r.load(line(2), false);
    r.wait_req(line(2), false);
    assert_eq!(r.phase(line(2)), Some(TXN_PHASE_ACTIVE));
    r.complete(line(2), false);
    let e = r.entry(line(2)).expect("settling entry retained");
    assert_eq!(e.phase, TXN_PHASE_SETTLE, "ACTIVE->SETTLE stored");
    assert!(!e.protected, "reservation intact, no replay");
    assert_eq!(e.waiter_idx, idx);
    assert_eq!(r.resident(line(2)), CohState::Invalid, "install gated");
    assert_ne!(r.resident(line(1)), CohState::Invalid);
    r.cov.hit("settle_stored");
    r.ticks(10);
    assert_ne!(r.resident(line(2)), CohState::Invalid, "install after ack");
    assert_eq!(r.resp_count(idx), 1, "waiter answered exactly once");
    assert!(r.entry(line(2)).is_none(), "SETTLE->RETIRE->FREE");
    r.cov.hit("settle_retire_free");
    r.cov.close(&["settle_stored", "settle_retire_free"]);
}
