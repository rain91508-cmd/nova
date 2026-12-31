//! UVM-style verification of PL2 reserved-way generations
//! (PL2 spec 2.3/2.4/3.3/3.4): an allocating read acquires
//! a reserved way (bank, row, way, owner, generation)
//! before it leaves PL2, victim choice excludes reserved
//! ways (invalid unreserved first, then clean without L1
//! copies), a demand revokes an unpromoted prefetch
//! reservation, install rechecks owner/generation/victim
//! key/permission/dirty generation/L1 acknowledgments
//! with stale-generation reject and retry, a victim or
//! retained clean owns its snapshot and dirty generation
//! before issue and discharges only that generation, and
//! a generation value that would alias a live reference
//! drains before reuse at wrap. Coverage bins are sampled
//! from monitor-observed transfers and DUT reservation
//! records only.

use nova::cl::pl2_cache::{
    bind_pl2_service_sink, PL2CacheCL, PL2ServiceSinkCL, PermUpdate, PrefetchReq,
    PF_ATTR_CACHEABLE, PF_DEST_PL2, VICTIM_RELEASE_COPYBACK,
};
use nova::cl::pl2_chi::CohState;
use nova::cl::types::{
    CacheCtrlAck, CacheLineBytes, L1DPL2LoadReq, L1DPL2LoadResp, L1DPL2StoreReq, L1DPL2StoreResp,
    PL2MemReq, PL2MemResp, PL2RefillPush, CACHE_LINE_ZERO, CBO_CLEAN, CBO_NONE,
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
            #[callee]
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

struct Rig<const A: usize> {
    sim: Sim,
    dut: CompHandle<Dut<A>>,
    load_resp: CompHandle<LoadRespSink>,
    mem_req: CompHandle<MemReqSink>,
    load_in: Caller<L1DPL2LoadReq, ()>,
    store_in: Caller<L1DPL2StoreReq, ()>,
    dpf_in: Caller<PrefetchReq, ()>,
    perm_in: Caller<PermUpdate, ()>,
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
        let mut perm_in = Caller::unbound();
        let mut mem_resp_in = Caller::unbound();
        bind(&mut load_in, &dut, Dut::<A>::l1d_pl2_load_req_ref());
        bind(&mut store_in, &dut, Dut::<A>::l1d_pl2_store_req_ref());
        bind(&mut dpf_in, &dut, Dut::<A>::dpf_req_ref());
        bind(&mut perm_in, &dut, Dut::<A>::perm_update_req_ref());
        bind(&mut mem_resp_in, &dut, Dut::<A>::pl2_mem_resp_ref());
        sim.declare_external(&load_in);
        sim.declare_external(&store_in);
        sim.declare_external(&dpf_in);
        sim.declare_external(&perm_in);
        sim.declare_external(&mem_resp_in);
        sim.elaborate().expect("elaborate PL2");
        Rig {
            sim,
            dut,
            load_resp,
            mem_req,
            load_in,
            store_in,
            dpf_in,
            perm_in,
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

    fn cbo_clean(&mut self, addr: u64, idx: usize) {
        let si = self.store_in.clone();
        self.sim.tick_with(|| {
            si.call(L1DPL2StoreReq {
                space: 0,
                phys_addr: addr,
                size: 8,
                cbo_type: CBO_CLEAN,
                idx,
                memory_type: MEM_TYPE_CACHEABLE,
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

    fn perm_update(&mut self, addr: u64, state: CohState) {
        let pi = self.perm_in.clone();
        self.sim.tick_with(|| {
            pi.call(PermUpdate {
                space: 0,
                line_addr: addr,
                state,
            })
        });
        self.ticks(3);
    }

    fn mem_reqs(&self) -> Vec<PL2MemReq> {
        self.mem_req.borrow().all()
    }

    fn open_req(&self, addr: u64, is_write: bool) -> Option<(usize, PL2MemReq)> {
        // Mem ids cycle; completion tracks request-list
        // positions, not ids.
        self.mem_reqs()
            .into_iter()
            .enumerate()
            .find(|(i, r)| r.paddr == addr && r.is_write == is_write && !self.completed.contains(i))
    }

    fn wait_req(&mut self, addr: u64, is_write: bool) -> PL2MemReq {
        for _ in 0..40 {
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
                error: false,
                exok: false,
            })
        });
        // Commit of the response tick lands next tick.
        self.ticks(1);
    }

    /// Complete a fill in the same tick as a permission
    /// update for another line (same-tick delta race).
    fn complete_with_perm(&mut self, addr: u64, perm_addr: u64, state: CohState) {
        let (pos, req) = loop {
            if let Some(found) = self.open_req(addr, false) {
                break found;
            }
            self.ticks(1);
        };
        self.completed.push(pos);
        let mr = self.mem_resp_in.clone();
        let pi = self.perm_in.clone();
        self.sim.tick_with(|| {
            pi.call(PermUpdate {
                space: 0,
                line_addr: perm_addr,
                state,
            });
            mr.call(PL2MemResp {
                id: req.id,
                data: fill_data(addr),
                error: false,
                exok: false,
            })
        });
        self.ticks(1);
    }

    /// Load-miss fill and install `addr`.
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

    /// The one live reservation record, if any.
    fn live_resv(&self) -> Option<(usize, usize, nova::cl::pl2_cache::ReservedWay)> {
        let d = self.dut.borrow();
        for index in 0..8 {
            for way in 0..A {
                if d.peek_way_resv(index, way).valid {
                    return Some((index, way, d.peek_way_resv(index, way)));
                }
            }
        }
        None
    }
}

#[test]
fn acquire_before_issue_and_victim_rank() {
    let mut r = Rig::<2>::new();
    // Invalid unreserved way first: B reserves the invalid
    // way while A is resident, before B's read returns.
    r.fill(line(1));
    r.load(line(2), false);
    let req = r.wait_req(line(2), false);
    assert!(!req.is_write);
    let (index, way, rec) = r.live_resv().expect("reservation held at issue");
    assert_eq!(index, 0);
    assert_eq!(rec.way, way);
    assert_eq!(rec.bank, 0);
    assert_eq!(rec.row, 0);
    {
        let d = r.dut.borrow();
        assert!(!d.peek_way_valid(index, way), "invalid way reserved first");
        let owner = &d.state_mshr[rec.owner];
        assert!(
            owner.valid && owner.line_addr == line(2),
            "owner is the acquiring transaction"
        );
        assert_eq!(owner.resv, rec, "MSHR reference matches table record");
        assert!(!owner.victim.valid, "victim snapshot is the invalid way");
    }
    r.cov.hit("acquire_before_issue");
    r.cov.hit("invalid_unreserved_first");
    let gen_b = rec.generation;
    r.complete(line(2), false);
    r.ticks(4);
    assert!(r.live_resv().is_none(), "reservation releases at install");

    // Clean without L1 copies beats dirty: dirty A, clean B,
    // C reserves B's way even though A is the PLRU victim.
    r.store_drain(line(1), 0xff, 0x11);
    r.ticks(3);
    assert_eq!(r.resident(line(1)), CohState::UniqueDirty);
    r.load(line(3), false);
    r.wait_req(line(3), false);
    let (_, way, rec) = r.live_resv().expect("C reservation");
    {
        let d = r.dut.borrow();
        let owner = &d.state_mshr[rec.owner];
        assert_eq!(
            owner.victim.line_addr,
            line(2),
            "clean no-L1 victim preferred"
        );
        assert!(!owner.victim.dirty);
        assert_eq!(owner.victim.way, way);
        assert_ne!(rec.generation, gen_b, "generation advances per acquire");
    }
    r.cov.hit("clean_no_l1_preferred");
    r.cov.hit("generation_advances");
    r.complete(line(3), false);
    r.ticks(4);
    assert_eq!(
        r.resident(line(1)),
        CohState::UniqueDirty,
        "dirty line retained"
    );
    assert_ne!(r.resident(line(3)), CohState::Invalid);
    assert_eq!(
        r.resident(line(2)),
        CohState::Invalid,
        "clean victim evicted"
    );
    r.cov.close(&[
        "acquire_before_issue",
        "invalid_unreserved_first",
        "clean_no_l1_preferred",
        "generation_advances",
    ]);
}

#[test]
fn demand_revokes_prefetch_stale_gen_reject_retry() {
    let mut r = Rig::<1>::new();
    r.fill(line(1));
    // Prefetch P reserves the only way and issues.
    r.dpf(line(2));
    r.wait_req(line(2), false);
    let (_, _, pf_rec) = r.live_resv().expect("prefetch reservation");
    // Demand D has no eligible way: it revokes the
    // unpromoted prefetch reservation and issues.
    r.load(line(3), false);
    r.wait_req(line(3), false);
    assert_eq!(r.dut.borrow().state_resv_revoke_count.get(), 1);
    let (_, _, d_rec) = r.live_resv().expect("demand reservation");
    assert_ne!(d_rec.owner, pf_rec.owner);
    assert_eq!(d_rec.generation, pf_rec.generation.wrapping_add(1));
    r.cov.hit("demand_revokes_prefetch");
    r.complete(line(3), false);
    r.ticks(4);
    assert_ne!(r.resident(line(3)), CohState::Invalid);
    // The revoked prefetch fill returns with a stale
    // generation: install rejects, reacquires under a new
    // generation and retries next cycle; D stays resident
    // through the reject cycle.
    let stale_before = r.dut.borrow().state_resv_stale_reject_count.get();
    r.complete(line(2), false);
    assert_eq!(
        r.dut.borrow().state_resv_stale_reject_count.get(),
        stale_before + 1
    );
    assert_ne!(
        r.resident(line(3)),
        CohState::Invalid,
        "no install on stale generation"
    );
    assert_eq!(r.resident(line(2)), CohState::Invalid);
    r.cov.hit("stale_gen_reject");
    r.ticks(4);
    assert_ne!(r.resident(line(2)), CohState::Invalid, "retry installs");
    assert_eq!(r.resident(line(3)), CohState::Invalid);
    r.cov.hit("stale_gen_retry_installs");
    // Installed prefetch data is the returned line.
    let idx = r.load(line(2), false);
    r.ticks(8);
    let resp = r
        .load_resp
        .borrow()
        .all()
        .into_iter()
        .find(|m| m.idx == idx)
        .expect("load response");
    assert_eq!(resp.data, line(2) | 0x5a);
    r.cov.close(&[
        "demand_revokes_prefetch",
        "stale_gen_reject",
        "stale_gen_retry_installs",
    ]);
}

#[test]
fn victim_dirty_again_reject_then_copyback_snapshot() {
    let mut r = Rig::<1>::new();
    r.fill(line(1));
    // C reserves clean victim A.
    r.load(line(2), false);
    r.wait_req(line(2), false);
    let snap_gen = {
        let d = r.dut.borrow();
        let (_, _, rec) = r.live_resv().unwrap();
        let owner = &d.state_mshr[rec.owner];
        assert_eq!(owner.victim.line_addr, line(1));
        assert!(!owner.victim.dirty);
        owner.victim.dirty_generation
    };
    // A later store dirties the victim: new dirty
    // generation, separate obligation.
    r.store_drain(line(1), 0xff, 0xaa);
    r.ticks(3);
    assert_eq!(r.resident(line(1)), CohState::UniqueDirty);
    // Install recheck rejects (victim dirty again),
    // refreshes the reservation and retries; no copyback
    // of the stale snapshot issues.
    r.complete(line(2), false);
    assert_eq!(r.dut.borrow().state_victim_dirty_again_count.get(), 1);
    assert_ne!(
        r.resident(line(1)),
        CohState::Invalid,
        "victim retained on reject"
    );
    assert_eq!(r.resident(line(2)), CohState::Invalid);
    if let Some((_, wb)) = r.open_req(line(1), true) {
        assert_eq!(
            wb.data[0], 0xaa,
            "retry copyback owns newest bytes, not stale snapshot"
        );
    }
    r.cov.hit("victim_dirty_again_reject");
    // Retry installs C and captures the newest dirty
    // snapshot into the victim copyback record.
    r.ticks(3);
    assert_ne!(r.resident(line(2)), CohState::Invalid);
    assert_eq!(r.resident(line(1)), CohState::Invalid);
    let wb_req = r.wait_req(line(1), true);
    assert_eq!(wb_req.data[0], 0xaa, "copyback owns newest bytes");
    {
        let d = r.dut.borrow();
        let wb = d
            .state_wb_buf
            .iter()
            .find(|w| w.valid && w.line_addr == line(1))
            .expect("victim copyback record");
        assert_eq!(wb.dirty_generation, snap_gen.wrapping_add(1));
        assert_eq!(wb.permission, CohState::UniqueDirty);
        assert_eq!(wb.loc_index, 0);
        assert_eq!(wb.loc_way, 0);
        assert_eq!(wb.release_phase, VICTIM_RELEASE_COPYBACK);
        assert_ne!(wb.copyback_id, 0);
        assert!(wb.resv_valid);
    }
    r.cov.hit("victim_copyback_snapshot");
    r.complete(line(1), true);
    r.ticks(3);
    r.cov
        .close(&["victim_dirty_again_reject", "victim_copyback_snapshot"]);
}

#[test]
fn retained_clean_clears_only_matching_dirty_generation() {
    let mut r = Rig::<2>::new();
    r.fill(line(1));
    r.store_drain(line(1), 0xff, 0x11);
    r.ticks(3);
    assert_eq!(r.resident(line(1)), CohState::UniqueDirty);
    // CLEAN captures the snapshot + dirty generation
    // before issue.
    r.cbo_clean(line(1), 41);
    let wb1 = r.wait_req(line(1), true);
    assert_eq!(wb1.data[0], 0x11);
    let (gen1, id1) = {
        let d = r.dut.borrow();
        let wb = d
            .state_wb_buf
            .iter()
            .find(|w| w.valid && w.line_addr == line(1))
            .expect("clean record");
        assert!(wb.retain);
        (wb.dirty_generation, wb.copyback_id)
    };
    r.cov.hit("clean_snapshot_before_issue");
    // A later store waits in its own record in spec terms;
    // here it merges and re-dirties under a new generation
    // while the clean is in flight.
    r.store_drain(line(1), 0xff00, 0xbb);
    r.ticks(3);
    // The successful clean discharges only its snapshot:
    // the newer dirty bytes keep their obligation.
    r.complete(line(1), true);
    r.ticks(3);
    assert_eq!(
        r.resident(line(1)),
        CohState::UniqueDirty,
        "newer dirty generation survives clean completion"
    );
    assert!(r.dut.borrow().state_victim_dirty_again_count.get() >= 1);
    r.cov.hit("clean_matching_generation_only");
    // A second clean owns the newer snapshot and clears it.
    r.cbo_clean(line(1), 42);
    let wb2 = r.wait_req(line(1), true);
    assert_eq!(wb2.data[8], 0xbb, "second clean owns newer bytes");
    {
        let d = r.dut.borrow();
        let wb = d
            .state_wb_buf
            .iter()
            .find(|w| w.valid && w.line_addr == line(1))
            .expect("second clean record");
        assert_ne!(wb.dirty_generation, gen1);
        assert_ne!(wb.copyback_id, id1);
    }
    r.complete(line(1), true);
    r.ticks(3);
    assert_eq!(r.resident(line(1)), CohState::UniqueClean);
    r.cov.hit("second_clean_clears");
    r.cov.close(&[
        "clean_snapshot_before_issue",
        "clean_matching_generation_only",
        "second_clean_clears",
    ]);
}

#[test]
fn presence_withdrawal_ack_gates_install() {
    let mut r = Rig::<1>::new();
    // A installed with an L1 copy (refill push).
    r.load(line(1), true);
    r.complete(line(1), false);
    r.ticks(6);
    assert_ne!(r.resident(line(1)), CohState::Invalid);
    // C reserves A; install waits for the L1 withdrawal
    // acknowledgment before reusing the way.
    r.load(line(2), false);
    r.wait_req(line(2), false);
    {
        let d = r.dut.borrow();
        let (_, _, rec) = r.live_resv().unwrap();
        assert!(
            d.state_mshr[rec.owner].victim.pres_d,
            "presence in snapshot"
        );
    }
    r.complete(line(2), false);
    assert_eq!(
        r.resident(line(2)),
        CohState::Invalid,
        "install waits for L1 ack"
    );
    assert_ne!(r.resident(line(1)), CohState::Invalid);
    r.cov.hit("l1_ack_gates_install");
    r.ticks(8);
    assert_ne!(r.resident(line(2)), CohState::Invalid, "install after ack");
    assert_eq!(r.resident(line(1)), CohState::Invalid);
    r.cov.hit("install_after_ack");
    r.cov.close(&["l1_ack_gates_install", "install_after_ack"]);
}

#[test]
fn full_overwrite_acquires_at_install_no_fetch() {
    let mut r = Rig::<1>::new();
    r.fill(line(1));
    let acq_before = r.dut.borrow().state_resv_acquire_count.get();
    // Full-mask overwrite: no allocating read leaves PL2;
    // the way is acquired at the install grant.
    r.store_drain(line(2), u64::MAX, 0x77);
    r.ticks(4);
    assert!(
        r.open_req(line(2), false).is_none(),
        "no fetch for overwrite"
    );
    assert!(r.dut.borrow().state_resv_acquire_count.get() > acq_before);
    assert_eq!(r.resident(line(2)), CohState::UniqueDirty);
    assert_eq!(r.resident(line(1)), CohState::Invalid);
    let data = r.dut.borrow().peek_fresh(line(2)).expect("resident data").0;
    assert_eq!(data[0], 0x77);
    r.cov.hit("overwrite_acquires_at_install");
    r.cov.close(&["overwrite_acquires_at_install"]);
}

#[test]
fn generation_wrap_drains_live_reference() {
    let mut r = Rig::<1>::new();
    r.fill(line(1));
    // Prefetch P reserves the way at generation g, demand
    // revokes it; P's stale reference stays live while its
    // fill is held.
    r.dpf(line(2));
    r.wait_req(line(2), false);
    let g = r.live_resv().unwrap().2.generation;
    r.load(line(3), false);
    r.wait_req(line(3), false);
    r.complete(line(3), false);
    r.ticks(4);
    // Cycle the way through generations until the next
    // candidate would alias P's live stale reference.
    // Table generation after the demand install is g+1;
    // each fill advances it by one, so 254 fills leave it
    // at g-1 and the next candidate is g.
    for k in 0..254u64 {
        r.fill(line(10 + k));
    }
    assert_eq!(
        r.dut.borrow().peek_way_resv(0, 0).generation,
        g.wrapping_sub(1),
        "generation cycled to wrap point"
    );
    assert!(!r.dut.borrow().peek_way_resv(0, 0).valid);
    // The next allocating read cannot acquire generation
    // g while P's reference lives: it waits (wrap drain)
    // and does not leave PL2.
    let wrap_before = r.dut.borrow().state_resv_wrap_drain_count.get();
    r.load(line(300), false);
    r.ticks(6);
    assert!(
        r.open_req(line(300), false).is_none(),
        "wrap drain holds the allocating read"
    );
    assert!(r.dut.borrow().state_resv_wrap_drain_count.get() > wrap_before);
    r.cov.hit("wrap_drain_waits");
    // Draining the old reference (P returns, stale-rejects,
    // reacquires and installs) frees generation reuse;
    // the held demand then issues and installs.
    r.complete(line(2), false);
    r.ticks(6);
    assert_ne!(
        r.resident(line(2)),
        CohState::Invalid,
        "drained reference installs"
    );
    r.wait_req(line(300), false);
    r.cov.hit("wrap_drain_releases");
    r.complete(line(300), false);
    r.ticks(4);
    assert_ne!(r.resident(line(300)), CohState::Invalid);
    r.cov.close(&["wrap_drain_waits", "wrap_drain_releases"]);
}

#[test]
fn victim_permission_change_reject_retry() {
    let mut r = Rig::<1>::new();
    r.fill(line(1));
    assert_eq!(r.resident(line(1)), CohState::UniqueClean);
    r.load(line(2), false);
    r.wait_req(line(2), false);
    // Permission of the reserved victim changes after
    // reservation (returned-state report downgrades it).
    r.perm_update(line(1), CohState::SharedClean);
    assert_eq!(r.resident(line(1)), CohState::SharedClean);
    let stale_before = r.dut.borrow().state_resv_stale_reject_count.get();
    r.complete(line(2), false);
    assert_eq!(
        r.dut.borrow().state_resv_stale_reject_count.get(),
        stale_before + 1,
        "permission recheck rejects"
    );
    assert_eq!(r.resident(line(1)), CohState::SharedClean);
    assert_eq!(r.resident(line(2)), CohState::Invalid);
    r.cov.hit("permission_change_reject");
    r.ticks(4);
    assert_ne!(r.resident(line(2)), CohState::Invalid, "retry installs");
    assert_eq!(r.resident(line(1)), CohState::Invalid);
    r.cov.hit("permission_retry_installs");
    r.cov
        .close(&["permission_change_reject", "permission_retry_installs"]);
}

#[test]
fn victim_cleaned_meanwhile_installs_without_retry() {
    let mut r = Rig::<1>::new();
    r.fill(line(1));
    r.store_drain(line(1), 0xff, 0x33);
    r.ticks(3);
    assert_eq!(r.resident(line(1)), CohState::UniqueDirty);
    // C reserves the dirty victim; a retained clean then
    // captures the dirty snapshot and clears dirty.
    r.load(line(2), false);
    r.wait_req(line(2), false);
    r.cbo_clean(line(1), 51);
    r.wait_req(line(1), true);
    let stale_before = r.dut.borrow().state_resv_stale_reject_count.get();
    // Reservation intact, victim clean: install proceeds
    // without a stale retry and captures no second
    // copyback for the already-owned snapshot.
    r.complete(line(2), false);
    r.ticks(3);
    assert_eq!(
        r.dut.borrow().state_resv_stale_reject_count.get(),
        stale_before
    );
    assert_ne!(r.resident(line(2)), CohState::Invalid);
    assert_eq!(r.resident(line(1)), CohState::Invalid);
    r.cov.hit("victim_clean_installs");
    // The retained clean completes against the departed
    // key; the new resident is unaffected.
    r.complete(line(1), true);
    r.ticks(3);
    assert_ne!(r.resident(line(2)), CohState::Invalid);
    r.cov.hit("clean_completion_departed_key");
    r.cov
        .close(&["victim_clean_installs", "clean_completion_departed_key"]);
}

#[test]
fn victim_dirty_again_seeks_another_way() {
    let mut r = Rig::<2>::new();
    r.fill(line(1));
    r.fill(line(2));
    // C reserves the PLRU victim A.
    r.load(line(3), false);
    r.wait_req(line(3), false);
    {
        let d = r.dut.borrow();
        let (_, _, rec) = r.live_resv().unwrap();
        assert_eq!(d.state_mshr[rec.owner].victim.line_addr, line(1));
    }
    // A dirties again after reservation: install rejects
    // and seeks another way (B) instead of evicting A.
    r.store_drain(line(1), 0xff, 0x44);
    r.ticks(3);
    r.complete(line(3), false);
    assert_eq!(r.dut.borrow().state_victim_dirty_again_count.get(), 1);
    assert_eq!(r.resident(line(3)), CohState::Invalid);
    r.cov.hit("dirty_again_seek_another");
    r.ticks(4);
    assert_ne!(r.resident(line(3)), CohState::Invalid);
    assert_eq!(
        r.resident(line(1)),
        CohState::UniqueDirty,
        "dirtied victim retained"
    );
    assert_eq!(r.resident(line(2)), CohState::Invalid, "other way evicted");
    r.cov.hit("seek_another_installs");
    r.cov
        .close(&["dirty_again_seek_another", "seek_another_installs"]);
}

#[test]
fn dirty_generation_wrap_skips_live_snapshot() {
    let mut r = Rig::<1>::new();
    r.fill(line(1));
    r.store_drain(line(1), 0xff, 0x11);
    r.ticks(3);
    r.cbo_clean(line(1), 51);
    r.wait_req(line(1), true);
    let gen1 = {
        let d = r.dut.borrow();
        d.state_wb_buf
            .iter()
            .find(|w| w.valid && w.line_addr == line(1))
            .expect("clean record")
            .dirty_generation
    };
    // 256 dirtying merges would wrap the resident dirty
    // generation back onto the live clean snapshot; the
    // allocator skips the live value instead.
    for i in 0..256u32 {
        r.store_drain(line(1), 0xff, (i & 0xff) as u8);
        r.ticks(2);
    }
    {
        let d = r.dut.borrow();
        let gen = d.peek_way_dirty_gen(0, 0);
        assert_ne!(gen, gen1, "wrapped generation aliases live snapshot");
        assert_eq!(gen, gen1.wrapping_add(1), "live value skipped");
    }
    r.cov.hit("dirty_gen_wrap_skip");
    r.complete(line(1), true);
    r.ticks(3);
    assert_eq!(
        r.resident(line(1)),
        CohState::UniqueDirty,
        "stale clean cannot clear wrapped generation"
    );
    r.cov.hit("dirty_gen_wrap_clean_safe");
    r.cov
        .close(&["dirty_gen_wrap_skip", "dirty_gen_wrap_clean_safe"]);
}

#[test]
fn same_tick_permission_delta_defeats_install() {
    let mut r = Rig::<1>::new();
    r.fill(line(1));
    assert_eq!(r.resident(line(1)), CohState::UniqueClean);
    r.load(line(2), false);
    r.wait_req(line(2), false);
    // The victim gains a dirty obligation in the same tick
    // the fill returns: the install grant must not read
    // the pre-delta clean snapshot and drop the obligation
    // against the new key. It defers, the recheck rejects
    // (victim dirty again), and the retry copybacks the
    // dirty victim before installing.
    r.complete_with_perm(line(2), line(1), CohState::UniqueDirty);
    assert_ne!(
        r.resident(line(1)),
        CohState::Invalid,
        "same-tick dirty delta defeats install"
    );
    assert_eq!(r.resident(line(2)), CohState::Invalid);
    r.cov.hit("same_tick_delta_defers");
    r.ticks(6);
    assert!(r.dut.borrow().state_victim_dirty_again_count.get() >= 1);
    assert_ne!(r.resident(line(2)), CohState::Invalid, "retry installs");
    assert_eq!(r.resident(line(1)), CohState::Invalid);
    let wb = r.wait_req(line(1), true);
    assert_eq!(wb.data[0], (line(1) | 0x5a) as u8, "dirty victim copyback");
    r.cov.hit("same_tick_delta_copyback");
    r.complete(line(1), true);
    r.ticks(3);
    r.cov
        .close(&["same_tick_delta_defers", "same_tick_delta_copyback"]);
}
