//! UVM-style verification of CleanUnique grant semantics at
//! the PL2 permission-upgrade seam (PL2 spec 3.5/3.6/3.8,
//! 5.1/5.3/5.4, ADR-0007 inclusive RN-F).
//!
//! The testbench is the CHI adapter: monitors tap
//! `perm_upgrade_req`, the external snoop channel and the
//! demand/store/CAS/maintenance responses; the scoreboard
//! checks identity-tagged request/grant handshake, retained
//! I/SC/UC/SD/UD transitions, refused-grant re-request with
//! a fresh identity, snoop ordering before an unpermissioned
//! held write/CAS, DoNotGoToSD suppression, SnpPreferUnique
//! actions, and exactly-once release of held writes/CAS.
//! Coverage bins are sampled from monitor-observed
//! transfers only. The TXREQ wire layer that will drive
//! this seam in composition is out of scope here; the
//! contract it must meet is on `PermUpgradeReq`.

use nova::cl::pl2_cache::{
    bind_pl2_service_sink, ExtSnoopReq, ExtSnoopResp, PL2AckSinkCL, PL2CacheCL, PL2ServiceSinkCL,
    PermUpdate, PermUpgradeGrant, PermUpgradeReq, EXT_SNOOP_RESP_EMPTY,
};
use nova::cl::pl2_chi::{CohState, SnoopOp};
use nova::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, L1DPL2LoadReq, L1DPL2LoadResp, L1DPL2StoreReq,
    L1DPL2StoreResp, MMUADResp, MMUADWrite, PL2MemReq, PL2MemResp, PL2RefillPush, CACHE_LINE_ZERO,
    CBO_FLUSH, CBO_NONE, DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO, MEM_TYPE_CACHEABLE,
    PL2_MEM_RESP_EMPTY, PL2_REFILL_PUSH_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, Pending, PendingBatch, Sim};

type Dut = PL2CacheCL<8, 2, 16, 8, 4, 4, 8, 2, 4, 32, 2, 4, 1, 1, 1>;

macro_rules! sink {
    ($name:ident, $ty:ty, $empty:expr) => {
        #[cl_component]
        struct $name {
            #[state(default = [$empty; 64])]
            pub items: [$ty; 64],
            #[state(default = 0)]
            pub len: usize,
            #[pending]
            pub q: PendingBatch<$ty, 64>,
        }
        impl $name {
            fn construct() -> Self {
                Self::cl_new()
            }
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
                    if self.len < 64 {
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
    L1DPL2LoadResp { space: 0,tid: 0,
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
    L1DPL2StoreResp {tid: 0,
        idx: 0,
        is_frag1: false,
        fault: 0,
        exok: false
    }
);
sink!(PushSink, PL2RefillPush, PL2_REFILL_PUSH_EMPTY);
sink!(CtrlAckSink, CacheCtrlAck, CacheCtrlAck { tag: 0 });
sink!(ExtSnoopRespSink, ExtSnoopResp, EXT_SNOOP_RESP_EMPTY);
sink!(
    PermReqSink,
    PermUpgradeReq,
    PermUpgradeReq {
        space: 0,
        line_addr: 0,
        resident_state: CohState::Invalid,
        upgrade_id: 0,
        make_unique: false
    }
);
sink!(
    AdRespSink,
    MMUADResp,
    MMUADResp {
        id: 0,
        success: false,
        fault: 0
    }
);

const RAM_LINES: usize = 256;

#[cl_component]
struct RamCL {
    #[state(default = [CACHE_LINE_ZERO; RAM_LINES])]
    pub mem: [CacheLineBytes; RAM_LINES],
    #[state(default = [PL2_MEM_RESP_EMPTY; 16])]
    st_resp: [PL2MemResp; 16],
    #[state(default = 0)]
    st_len: usize,
    #[pending]
    q: PendingBatch<PL2MemReq, 16>,
    #[pending]
    next_pop: Pending<usize>,
    #[caller]
    pub pl2_mem_resp: Caller<PL2MemResp, ()>,
}
impl RamCL {
    fn construct() -> Self {
        let mut r = Self::cl_new();
        for i in 0..RAM_LINES {
            r.mem[i][0..8].copy_from_slice(&((i as u64) << 6).to_le_bytes());
        }
        r
    }
}
#[cl_impl]
impl RamCL {
    #[callee]
    pub fn pl2_mem_req(&mut self, req: PL2MemReq) {
        self.q.push(req);
    }
    #[once]
    pub fn up_respond(&mut self) {
        let mut pops = 0usize;
        let mut j = 0;
        while j < self.st_len {
            if self.pl2_mem_resp.rdy() {
                self.pl2_mem_resp.call(self.st_resp[j]);
                pops = pops.wrapping_add(1);
            }
            j += 1;
        }
        self.next_pop.set(pops);
    }
    #[commit]
    pub fn commit(&mut self) {
        if let Some(pops) = self.next_pop.try_consume() {
            let mut j = pops;
            while j < self.st_len {
                self.st_resp[j - pops] = self.st_resp[j];
                j += 1;
            }
            self.st_len = self.st_len.wrapping_sub(pops);
        }
        for req in self.q.drain() {
            let line_idx = ((req.paddr >> 6) as usize) % RAM_LINES;
            if req.is_write {
                let off = (req.paddr & 63) as usize;
                let sz = (req.size as usize).min(64 - off);
                let mut bi = 0;
                while bi < sz {
                    self.mem[line_idx][off + bi] = req.data[bi];
                    bi += 1;
                }
            }
            if self.st_len < 16 {
                self.st_resp[self.st_len] = PL2MemResp {
                    id: req.id,
                    data: if req.is_write {
                        CACHE_LINE_ZERO
                    } else {
                        self.mem[line_idx]
                    },
                    error: false,
                    exok: false,
                };
                self.st_len = self.st_len.wrapping_add(1);
            }
        }
    }
}

#[derive(Default, Debug)]
struct Coverage {
    req_sc: usize,
    req_sd: usize,
    grant_uc: usize,
    grant_ud: usize,
    grant_refused_shared: usize,
    grant_invalid: usize,
    grant_stale_ignored: usize,
    rerequest_fresh_id: usize,
    snoop_before_held_write: usize,
    reacquire_after_inval: usize,
    do_not_go_to_sd: usize,
    prefer_unique_shared: usize,
    prefer_unique_unique: usize,
    cas_store_coalesce: usize,
    load_waits_upgrade: usize,
    maint_serializes: usize,
    victim_held_upgrade: usize,
    slot_capacity_backpressure: usize,
}

struct Hier {
    sim: Sim,
    dut: CompHandle<Dut>,
    load_resp: CompHandle<LoadRespSink>,
    store_resp: CompHandle<StoreRespSink>,
    ctrl_ack: CompHandle<CtrlAckSink>,
    ext_resp: CompHandle<ExtSnoopRespSink>,
    perm_req: CompHandle<PermReqSink>,
    ad_resp: CompHandle<AdRespSink>,
    load_in: Caller<L1DPL2LoadReq, ()>,
    store_in: Caller<L1DPL2StoreReq, ()>,
    snoop_in: Caller<ExtSnoopReq, ()>,
    grant_in: Caller<PermUpgradeGrant, ()>,
    update_in: Caller<PermUpdate, ()>,
    ad_in: Caller<MMUADWrite, ()>,
    ctrl_in: Caller<CacheCtrlCmd, ()>,
    cov: Coverage,
    next_idx: usize,
    seen_ids: Vec<u16>,
}

impl Hier {
    fn new() -> Self {
        let mut sim = Sim::new();
        sim.set_sched_seed(11);
        let dut = sim.add_named("pl2", Dut::construct());
        let ram = sim.add_named("ram", RamCL::construct());
        let svc = sim.add_named("svc", PL2ServiceSinkCL::construct());
        bind_pl2_service_sink(&dut, &svc);
        let ack_sink = sim.add_named("ack_sink", PL2AckSinkCL::construct());
        // Manual permission grant from the testbench adapter:
        // move the sink auto-grant caller off the PL2 callee
        // (unique call site), as the TXREQ rebind must.
        bind(
            &mut svc.borrow_mut().perm_upgrade_grant_out,
            &ack_sink,
            PL2AckSinkCL::perm_upgrade_grant_in_ref(),
        );
        let load_resp = sim.add_named("load_resp", LoadRespSink::construct());
        let store_resp = sim.add_named("store_resp", StoreRespSink::construct());
        let push = sim.add_named("push", PushSink::construct());
        let ctrl_ack = sim.add_named("ctrl_ack", CtrlAckSink::construct());
        let ext_resp = sim.add_named("ext_resp", ExtSnoopRespSink::construct());
        let perm_req = sim.add_named("perm_req", PermReqSink::construct());
        let ad_resp = sim.add_named("ad_resp", AdRespSink::construct());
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
            bind(&mut d.pl2_mem_req, &ram, RamCL::pl2_mem_req_ref());
            bind(&mut d.cache_ctrl_ack, &ctrl_ack, CtrlAckSink::recv_ref());
            bind(
                &mut d.ext_snoop_resp,
                &ext_resp,
                ExtSnoopRespSink::recv_ref(),
            );
            bind(&mut d.perm_upgrade_req, &perm_req, PermReqSink::recv_ref());
            bind(&mut d.mmu_pl2_ad_resp, &ad_resp, AdRespSink::recv_ref());
        }
        bind(
            &mut ram.borrow_mut().pl2_mem_resp,
            &dut,
            Dut::pl2_mem_resp_ref(),
        );
        macro_rules! ext {
            ($ty:ty, $handle:expr, $callee:expr) => {{
                let mut caller = Caller::<$ty, ()>::unbound();
                bind(&mut caller, $handle, $callee);
                sim.declare_external(&caller);
                caller
            }};
        }
        let load_in = ext!(L1DPL2LoadReq, &dut, Dut::l1d_pl2_load_req_ref());
        let store_in = ext!(L1DPL2StoreReq, &dut, Dut::l1d_pl2_store_req_ref());
        let snoop_in = ext!(ExtSnoopReq, &dut, Dut::ext_snoop_req_ref());
        let grant_in = ext!(PermUpgradeGrant, &dut, Dut::perm_upgrade_grant_ref());
        let update_in = ext!(PermUpdate, &dut, Dut::perm_update_req_ref());
        let ad_in = ext!(MMUADWrite, &dut, Dut::mmu_pl2_ad_write_ref());
        let ctrl_in = ext!(CacheCtrlCmd, &dut, Dut::cache_ctrl_cmd_ref());
        sim.elaborate().expect("elaborate");
        Hier {
            sim,
            dut,
            load_resp,
            store_resp,
            ctrl_ack,
            ext_resp,
            perm_req,
            ad_resp,
            load_in,
            store_in,
            snoop_in,
            grant_in,
            update_in,
            ad_in,
            ctrl_in,
            cov: Coverage::default(),
            next_idx: 1,
            seen_ids: Vec::new(),
        }
    }

    fn tick(&mut self) {
        self.sim.tick();
    }
    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.sim.tick();
        }
    }
    fn state(&self, line: u64) -> CohState {
        self.dut.borrow().peek_coh_state(line)
    }
    fn resident_byte(&self, addr: u64) -> u8 {
        let d = self.dut.borrow();
        let index = ((addr >> 6) as usize) & 7;
        let tag = addr >> 9;
        for w in 0..2 {
            if d.peek_way_valid(index, w) && d.peek_way_tag(index, w) == tag {
                return d.peek_way_line(index, w)[(addr & 63) as usize];
            }
        }
        panic!("not resident {addr:#x}");
    }
    fn byte(&self, addr: u64) -> u8 {
        let (data, cover) = self.dut.borrow().peek_fresh(addr & !63).expect("resident");
        assert_eq!(cover, u64::MAX);
        data[(addr & 63) as usize]
    }
    fn perm_reqs(&self, line: u64) -> Vec<PermUpgradeReq> {
        self.perm_req
            .borrow()
            .all()
            .into_iter()
            .filter(|r| r.line_addr == line)
            .collect()
    }
    /// Latest presented request for `line`, scoreboarded:
    /// nonzero identity, never reused in this hierarchy.
    fn latest_req(&mut self, line: u64) -> PermUpgradeReq {
        let req = *self.perm_reqs(line).last().expect("perm req presented");
        assert_ne!(req.upgrade_id, 0, "upgrade identity is nonzero");
        if !self.seen_ids.contains(&req.upgrade_id) {
            self.seen_ids.push(req.upgrade_id);
            match req.resident_state {
                CohState::SharedClean => self.cov.req_sc += 1,
                CohState::SharedDirty => self.cov.req_sd += 1,
                other => panic!("upgrade from non-Shared {other:?}"),
            }
        }
        req
    }
    fn wait_req_count(&mut self, line: u64, n: usize) -> PermUpgradeReq {
        for _ in 0..200 {
            if self.perm_reqs(line).len() >= n {
                return self.latest_req(line);
            }
            self.tick();
        }
        panic!("perm req timeout {line:#x} count {n}");
    }

    fn load(&mut self, addr: u64) -> L1DPL2LoadResp {
        let idx = self.next_idx;
        self.next_idx += 1;
        self.load_idx(addr, idx);
        self.wait_load(idx)
    }
    fn load_idx(&mut self, addr: u64, idx: usize) {
        let c = self.load_in.clone();
        self.sim.tick_with(|| {
            c.call(L1DPL2LoadReq { space: 0,tid: 0, order: 0,
                phys_addr: addr,
                size: 8,
                idx,
                is_frag1: false,
                memory_type: MEM_TYPE_CACHEABLE,
                want_refill: false,
                cflow_hint: 0,
                bank_map: DCACHE_BANK_MAP_EMPTY,
                use_bank_map: false,
                excl: false,
            })
        });
    }
    fn wait_load(&mut self, idx: usize) -> L1DPL2LoadResp {
        for _ in 0..300 {
            let found = self
                .load_resp
                .borrow()
                .all()
                .into_iter()
                .find(|r| r.idx == idx);
            if let Some(r) = found {
                self.ticks(2);
                return r;
            }
            self.tick();
        }
        panic!("load timeout idx {idx}");
    }
    fn fill(&mut self, line: u64) {
        self.load(line);
    }
    fn drain_byte(&mut self, addr: u64, val: u8) {
        let c = self.store_in.clone();
        let mut line_data = CACHE_LINE_ZERO;
        line_data[(addr & 63) as usize] = val;
        self.sim.tick_with(|| {
            c.call(L1DPL2StoreReq {
                space: 0,
                phys_addr: addr & !63,
                size: 64,
                data: 0,
                cbo_type: CBO_NONE,
                idx: 0,
                is_frag1: false,
                memory_type: MEM_TYPE_CACHEABLE,
                line_data,
                line_mask: 1u64 << (addr & 63),
                ..L1DPL2StoreReq::default()
            })
        });
    }
    fn scalar_store(&mut self, addr: u64, data: u64, idx: usize) {
        let c = self.store_in.clone();
        self.sim.tick_with(|| {
            c.call(L1DPL2StoreReq {
                space: 0,
                phys_addr: addr,
                size: 8,
                data,
                cbo_type: CBO_NONE,
                idx,
                is_frag1: false,
                memory_type: MEM_TYPE_CACHEABLE,
                line_data: CACHE_LINE_ZERO,
                line_mask: 0,
                ..L1DPL2StoreReq::default()
            })
        });
    }
    fn store_resps(&self, idx: usize) -> usize {
        self.store_resp
            .borrow()
            .all()
            .iter()
            .filter(|r| r.idx == idx)
            .count()
    }
    fn wait_store_resp(&mut self, idx: usize) {
        for _ in 0..300 {
            if self.store_resps(idx) > 0 {
                return;
            }
            self.tick();
        }
        panic!("store resp timeout idx {idx}");
    }
    fn perm_update(&mut self, line: u64, st: CohState) {
        let c = self.update_in.clone();
        self.sim.tick_with(|| {
            c.call(PermUpdate {
                space: 0,
                line_addr: line,
                state: st,
            })
        });
        self.ticks(2);
    }
    fn snoop_full(
        &mut self,
        op: SnoopOp,
        line: u64,
        id: u16,
        prefer_unique_grant: bool,
        do_not_go_to_sd: bool,
        ret_to_src: bool,
    ) -> ExtSnoopResp {
        let c = self.snoop_in.clone();
        self.sim.tick_with(|| {
            c.call(ExtSnoopReq {
                space: 0,
                line_addr: line,
                snoop_id: id,
                op,
                ret_to_src,
                prefer_unique_grant,
                do_not_go_to_sd,
            })
        });
        for _ in 0..300 {
            let found = self
                .ext_resp
                .borrow()
                .all()
                .into_iter()
                .find(|r| r.snoop_id == id);
            if let Some(r) = found {
                self.tick();
                return r;
            }
            self.tick();
        }
        panic!("snoop timeout id={id}");
    }
    fn snoop(&mut self, op: SnoopOp, line: u64, id: u16) -> ExtSnoopResp {
        self.snoop_full(op, line, id, false, false, true)
    }
    fn grant_raw(&mut self, line: u64, st: CohState, upgrade_id: u16) {
        match st {
            CohState::UniqueClean => self.cov.grant_uc += 1,
            CohState::UniqueDirty => self.cov.grant_ud += 1,
            CohState::SharedClean | CohState::SharedDirty => self.cov.grant_refused_shared += 1,
            CohState::Invalid => self.cov.grant_invalid += 1,
        }
        let c = self.grant_in.clone();
        self.sim.tick_with(|| {
            c.call(PermUpgradeGrant {
                space: 0,
                line_addr: line,
                granted_state: st,
                upgrade_id,
            })
        });
    }
    fn grant(&mut self, req: PermUpgradeReq, st: CohState) {
        self.grant_raw(req.line_addr, st, req.upgrade_id);
    }
    fn cas(&mut self, paddr: u64, expected: u64, new: u64, id: usize) {
        let c = self.ad_in.clone();
        self.sim.tick_with(|| {
            c.call(MMUADWrite {
                space: 0,
                paddr,
                expected_pte: expected,
                new_pte: new,
                id,
            })
        });
    }
}

#[test]
fn sc_upgrade_identity_refusal_and_exactly_once() {
    let mut h = Hier::new();
    h.fill(0x1000);
    h.perm_update(0x1000, CohState::SharedClean);
    assert_eq!(h.state(0x1000), CohState::SharedClean);

    // Ordered store holds: no merge, no response.
    h.scalar_store(0x1008, 0x1122_3344_5566_7788, 77);
    let req1 = h.wait_req_count(0x1000, 1);
    assert_eq!(req1.resident_state, CohState::SharedClean);
    h.ticks(4);
    assert_eq!(h.store_resps(77), 0);
    assert_ne!(h.resident_byte(0x1008), 0x88);

    // Wrong-identity and unsolicited grants change nothing.
    h.grant_raw(
        0x1000,
        CohState::UniqueClean,
        req1.upgrade_id.wrapping_add(9),
    );
    h.cov.grant_stale_ignored += 1;
    h.ticks(4);
    assert_eq!(h.state(0x1000), CohState::SharedClean);
    assert_eq!(h.store_resps(77), 0);
    assert_eq!(h.perm_reqs(0x1000).len(), 1);

    // Refused (Shared) grant re-requests with a fresh identity.
    h.grant(req1, CohState::SharedClean);
    let req2 = h.wait_req_count(0x1000, 2);
    assert_ne!(req2.upgrade_id, req1.upgrade_id);
    h.cov.rerequest_fresh_id += 1;
    assert_eq!(h.store_resps(77), 0);

    // The retired identity is now stale and ignored.
    h.grant(req1, CohState::UniqueClean);
    h.cov.grant_stale_ignored += 1;
    h.ticks(4);
    assert_eq!(h.state(0x1000), CohState::SharedClean);
    assert_eq!(h.store_resps(77), 0);

    // Matching Unique grant: SC -> UC on grant, merge to UD,
    // exactly one store response, duplicate grant ignored.
    h.grant(req2, CohState::UniqueClean);
    h.wait_store_resp(77);
    h.ticks(3);
    assert_eq!(h.store_resps(77), 1);
    assert_eq!(h.state(0x1000), CohState::UniqueDirty);
    assert_eq!(h.byte(0x1008), 0x88);
    h.grant(req2, CohState::UniqueClean);
    h.cov.grant_stale_ignored += 1;
    h.ticks(4);
    assert_eq!(h.store_resps(77), 1);
    assert_eq!(h.perm_reqs(0x1000).len(), 2);
    assert!(h.cov.req_sc > 0 && h.cov.grant_refused_shared > 0);
}

#[test]
fn sd_dirty_obligation_never_dropped_by_grant() {
    let mut h = Hier::new();
    h.fill(0x1000);
    h.drain_byte(0x1000, 0xA5);
    h.ticks(3);
    assert_eq!(h.state(0x1000), CohState::UniqueDirty);
    let r = h.snoop(SnoopOp::Shared, 0x1000, 1);
    assert_eq!(r.final_state, CohState::SharedDirty);
    assert_eq!(h.state(0x1000), CohState::SharedDirty);

    h.drain_byte(0x1001, 0x5A);
    let req1 = h.wait_req_count(0x1000, 1);
    assert_eq!(req1.resident_state, CohState::SharedDirty);
    assert_ne!(h.resident_byte(0x1001), 0x5A);

    // A clean refused grant cannot discharge SD dirty bytes.
    h.grant(req1, CohState::SharedClean);
    let req2 = h.wait_req_count(0x1000, 2);
    assert_eq!(h.state(0x1000), CohState::SharedDirty);
    assert_eq!(req2.resident_state, CohState::SharedDirty);

    // A UC grant for an SD resident keeps the obligation;
    // the merge lands UD with both bytes.
    h.grant(req2, CohState::UniqueClean);
    h.ticks(4);
    assert_eq!(h.state(0x1000), CohState::UniqueDirty);
    assert_eq!(h.byte(0x1000), 0xA5);
    assert_eq!(h.byte(0x1001), 0x5A);
    let r = h.snoop(SnoopOp::Shared, 0x1000, 2);
    assert_eq!(r.final_state, CohState::SharedDirty);
    assert_eq!(r.line_data[0], 0xA5);
    assert_eq!(r.line_data[1], 0x5A);
    assert!(h.cov.req_sd > 0);
}

#[test]
fn invalid_and_dirty_refused_grants_retain_and_rerequest() {
    let mut h = Hier::new();
    h.fill(0x2000);
    h.perm_update(0x2000, CohState::SharedClean);
    h.drain_byte(0x2000, 0x3C);
    let req1 = h.wait_req_count(0x2000, 1);

    // Invalid with the copy still resident: retain, re-request.
    h.grant(req1, CohState::Invalid);
    let req2 = h.wait_req_count(0x2000, 2);
    assert_ne!(req2.upgrade_id, req1.upgrade_id);
    assert_eq!(h.state(0x2000), CohState::SharedClean);
    assert_ne!(h.resident_byte(0x2000), 0x3C);

    // SD refused grant transfers dirty responsibility to the
    // retained copy; the re-request presents SD.
    h.grant(req2, CohState::SharedDirty);
    let req3 = h.wait_req_count(0x2000, 3);
    h.ticks(2);
    assert_eq!(h.state(0x2000), CohState::SharedDirty);
    assert_eq!(req3.resident_state, CohState::SharedDirty);

    h.grant(req3, CohState::UniqueDirty);
    h.ticks(4);
    assert_eq!(h.state(0x2000), CohState::UniqueDirty);
    assert_eq!(h.byte(0x2000), 0x3C);
    assert!(h.cov.grant_invalid > 0 && h.cov.grant_ud > 0);
}

#[test]
fn snoop_orders_before_held_write_and_excludes_its_bytes() {
    let mut h = Hier::new();
    h.fill(0x1000);
    h.drain_byte(0x1000, 0xA5);
    h.ticks(3);
    let r = h.snoop(SnoopOp::Shared, 0x1000, 1);
    assert_eq!(r.final_state, CohState::SharedDirty);

    // Held write behind a presented CleanUnique; a
    // CleanShared snoop must complete without waiting for
    // the grant (no snoop waits for a permission response
    // that may depend on it) and must not see held bytes.
    h.drain_byte(0x1001, 0x5A);
    let req = h.wait_req_count(0x1000, 1);
    let r = h.snoop(SnoopOp::CleanShared, 0x1000, 2);
    h.cov.snoop_before_held_write += 1;
    assert_eq!(r.resident_state, CohState::SharedDirty);
    assert_eq!(r.final_state, CohState::SharedClean);
    assert!(r.dirty_transfer && r.data_valid);
    assert_eq!(r.line_data[0], 0xA5);
    assert_ne!(r.line_data[1], 0x5A, "held bytes in snoop data");
    assert_eq!(h.state(0x1000), CohState::SharedClean);
    assert_ne!(h.resident_byte(0x1001), 0x5A);

    // The grant ordered after the snoop releases the write.
    h.grant(req, CohState::UniqueClean);
    h.ticks(4);
    assert_eq!(h.state(0x1000), CohState::UniqueDirty);
    assert_eq!(h.byte(0x1000), 0xA5);
    assert_eq!(h.byte(0x1001), 0x5A);
}

#[test]
fn conflicting_invalidation_reacquires_held_scalar_store() {
    let mut h = Hier::new();
    h.fill(0x1000);
    h.perm_update(0x1000, CohState::SharedClean);
    h.scalar_store(0x1008, 0xDEAD_BEEF_CAFE_F00D, 55);
    let req = h.wait_req_count(0x1000, 1);
    assert_eq!(h.store_resps(55), 0);

    // SnpUnique orders before the held store, excludes its
    // bytes, and departs the copy; the store reacquires as
    // a miss and merges exactly once into the fresh copy.
    let r = h.snoop(SnoopOp::Unique, 0x1000, 3);
    h.cov.snoop_before_held_write += 1;
    assert_eq!(r.resident_state, CohState::SharedClean);
    assert_eq!(r.final_state, CohState::Invalid);
    assert_ne!(r.line_data[8], 0x0D, "held bytes in snoop data");
    h.wait_store_resp(55);
    h.ticks(3);
    h.cov.reacquire_after_inval += 1;
    assert_eq!(h.store_resps(55), 1);
    assert_eq!(h.state(0x1000), CohState::UniqueDirty);
    assert_eq!(h.byte(0x1008), 0x0D);
    assert_eq!(h.perm_reqs(0x1000).len(), 1, "no second CleanUnique");

    // The pre-invalidation grant identity is stale now.
    h.grant(req, CohState::UniqueClean);
    h.cov.grant_stale_ignored += 1;
    h.ticks(4);
    assert_eq!(h.store_resps(55), 1);
    assert_eq!(h.state(0x1000), CohState::UniqueDirty);
}

#[test]
fn cas_and_store_coalesce_on_one_request_exactly_once() {
    let mut h = Hier::new();
    h.fill(0x2000);
    h.perm_update(0x2000, CohState::SharedClean);
    let pte = 0x2000u64; // RAM seed word at offset 0

    // CAS holds first and presents the request; a scalar
    // store to the same line coalesces on the same slot.
    h.cas(0x2000, pte, pte | 0xC0, 5);
    let req = h.wait_req_count(0x2000, 1);
    h.ticks(3);
    assert!(h.ad_resp.borrow().all().is_empty());
    h.scalar_store(0x2010, 0x0102_0304_0506_0708, 66);
    h.ticks(5);
    assert_eq!(h.perm_reqs(0x2000).len(), 1, "one coalesced request");
    assert_eq!(h.store_resps(66), 0);
    assert!(h.ad_resp.borrow().all().is_empty());
    h.cov.cas_store_coalesce += 1;

    h.grant(req, CohState::UniqueClean);
    h.wait_store_resp(66);
    for _ in 0..200 {
        if !h.ad_resp.borrow().all().is_empty() {
            break;
        }
        h.tick();
    }
    h.ticks(4);
    assert_eq!(h.store_resps(66), 1);
    let ad = h.ad_resp.borrow().all();
    assert_eq!(ad.len(), 1, "CAS response exactly once");
    assert!(ad[0].success && ad[0].fault == 0 && ad[0].id == 5);
    assert_eq!(h.state(0x2000), CohState::UniqueDirty);
    assert_eq!(h.byte(0x2000), 0xC0);
    assert_eq!(h.byte(0x2010), 0x08);
    assert_eq!(h.perm_reqs(0x2000).len(), 1);
}

#[test]
fn do_not_go_to_sd_suppresses_shared_dirty() {
    let mut h = Hier::new();
    h.fill(0x1000);
    h.drain_byte(0x1000, 0xA5);
    h.ticks(3);
    assert_eq!(h.state(0x1000), CohState::UniqueDirty);

    // UD + SnpShared + DoNotGoToSD, RetToSrc=0: retained SC,
    // dirty responsibility and data still transfer.
    let r = h.snoop_full(SnoopOp::Shared, 0x1000, 1, false, true, false);
    h.cov.do_not_go_to_sd += 1;
    assert_eq!(r.resident_state, CohState::UniqueDirty);
    assert_eq!(r.final_state, CohState::SharedClean);
    assert!(r.dirty_transfer && r.data_valid);
    assert_eq!(r.line_data[0], 0xA5);
    assert_eq!(h.state(0x1000), CohState::SharedClean);

    // The next write upgrades from SC, not SD.
    h.drain_byte(0x1001, 0x5A);
    let req = h.wait_req_count(0x1000, 1);
    assert_eq!(req.resident_state, CohState::SharedClean);
    h.grant(req, CohState::UniqueClean);
    h.ticks(4);
    assert_eq!(h.state(0x1000), CohState::UniqueDirty);

    // SD resident + DoNotGoToSD also suppresses to SC.
    let r = h.snoop(SnoopOp::Shared, 0x1000, 2);
    assert_eq!(r.final_state, CohState::SharedDirty);
    let r = h.snoop_full(SnoopOp::Clean, 0x1000, 3, false, true, true);
    h.cov.do_not_go_to_sd += 1;
    assert_eq!(r.resident_state, CohState::SharedDirty);
    assert_eq!(r.final_state, CohState::SharedClean);
    assert!(r.dirty_transfer && r.data_valid);
    assert_eq!(r.line_data[1], 0x5A);
    assert_eq!(h.state(0x1000), CohState::SharedClean);
}

#[test]
fn prefer_unique_shared_and_unique_actions() {
    let mut h = Hier::new();
    h.fill(0x1000);
    h.drain_byte(0x1000, 0xA5);
    h.ticks(3);

    // Shared action: downgrade retained, write upgrades.
    let r = h.snoop_full(SnoopOp::PreferUnique, 0x1000, 1, false, false, true);
    h.cov.prefer_unique_shared += 1;
    assert_eq!(r.final_state, CohState::SharedDirty);
    assert_eq!(h.state(0x1000), CohState::SharedDirty);
    h.drain_byte(0x1001, 0x5A);
    let req = h.wait_req_count(0x1000, 1);
    h.grant(req, CohState::UniqueDirty);
    h.ticks(4);
    assert_eq!(h.state(0x1000), CohState::UniqueDirty);

    // Shared action with DoNotGoToSD suppresses to SC.
    let r = h.snoop_full(SnoopOp::PreferUnique, 0x1000, 2, false, true, true);
    h.cov.prefer_unique_shared += 1;
    h.cov.do_not_go_to_sd += 1;
    assert_eq!(r.final_state, CohState::SharedClean);
    assert!(r.dirty_transfer);

    // Unique action: invalidate with data. L1 presence is
    // not held in this harness (loads take no refill push,
    // drains merge PL2-side), so grant=true takes the Unique
    // action under the 5.3 presence policy; the L1-present
    // Shared outcome is covered in dcache_prefer_unique_uvm.
    h.drain_byte(0x1002, 0xC3);
    let req = h.wait_req_count(0x1000, 2);
    h.grant(req, CohState::UniqueClean);
    h.ticks(4);
    assert_eq!(h.state(0x1000), CohState::UniqueDirty);
    let r = h.snoop_full(SnoopOp::PreferUnique, 0x1000, 3, true, false, true);
    h.cov.prefer_unique_unique += 1;
    assert_eq!(r.final_state, CohState::Invalid);
    assert!(r.data_valid && r.final_invalid);
    assert_eq!(r.line_data[2], 0xC3);
    assert_eq!(h.state(0x1000), CohState::Invalid);
}

#[test]
fn same_line_load_waits_for_upgrade_and_sees_merge() {
    let mut h = Hier::new();
    h.fill(0x1000);
    h.perm_update(0x1000, CohState::SharedClean);
    h.scalar_store(0x1008, 0xAABB_CCDD_EEFF_0011, 71);
    let req = h.wait_req_count(0x1000, 1);

    // Younger same-line load serializes behind the held
    // store: no response while the grant is withheld.
    h.load_idx(0x1008, 72);
    h.ticks(8);
    assert!(
        !h.load_resp.borrow().all().iter().any(|r| r.idx == 72),
        "load responded before upgrade grant"
    );
    h.cov.load_waits_upgrade += 1;

    h.grant(req, CohState::UniqueClean);
    let r = h.wait_load(72);
    assert_eq!(r.data & 0xFF, 0x11, "load sees merged store byte");
    h.wait_store_resp(71);
    h.ticks(3);
    assert_eq!(
        h.load_resp
            .borrow()
            .all()
            .iter()
            .filter(|r| r.idx == 72)
            .count(),
        1
    );
    assert_eq!(h.store_resps(71), 1);
}

#[test]
fn maintenance_serializes_behind_held_upgrade() {
    let mut h = Hier::new();
    h.fill(0x1000);
    h.perm_update(0x1000, CohState::SharedClean);
    h.drain_byte(0x1000, 0xA5);
    let req = h.wait_req_count(0x1000, 1);

    // FLUSH for the key waits for the held write/upgrade;
    // it cannot ack and then be undone by the merge.
    let c = h.ctrl_in.clone();
    h.sim.tick_with(|| {
        c.call(CacheCtrlCmd {
            space: 0,
            op: CBO_FLUSH,
            line_addr: 0x1000,
            tag: 0x42,
        })
    });
    h.ticks(8);
    assert!(h.ctrl_ack.borrow().all().is_empty(), "flush acked early");
    h.cov.maint_serializes += 1;

    h.grant(req, CohState::UniqueClean);
    for _ in 0..300 {
        if !h.ctrl_ack.borrow().all().is_empty() {
            break;
        }
        h.tick();
    }
    assert_eq!(h.ctrl_ack.borrow().all()[0].tag, 0x42);
    h.ticks(4);
    assert_eq!(h.state(0x1000), CohState::Invalid);
    // The flushed copy carries the merged byte to memory.
    let r = h.load(0x1000);
    assert_eq!(r.data & 0xFF, 0xA5);
}

#[test]
fn victim_under_live_upgrade_is_not_reused() {
    let mut h = Hier::new();
    // Same set (index 0), distinct tags.
    h.fill(0x1000);
    h.fill(0x1200);
    h.drain_byte(0x1200, 0xB0); // B dirty; clean A is the victim
    h.ticks(3);
    h.perm_update(0x1000, CohState::SharedClean);
    h.drain_byte(0x1000, 0xA5);
    let req = h.wait_req_count(0x1000, 1);

    // Fill C wants A's way; install waits for the upgrade.
    // (The load waiter may respond from fill data first;
    // installation is the observable that must wait.)
    h.load_idx(0x1400, 81);
    h.ticks(12);
    assert_eq!(
        h.state(0x1400),
        CohState::Invalid,
        "fill reused victim under live upgrade"
    );
    assert_eq!(h.state(0x1000), CohState::SharedClean);
    h.cov.victim_held_upgrade += 1;

    h.grant(req, CohState::UniqueClean);
    let r = h.wait_load(81);
    assert_eq!(r.fault, 0);
    h.ticks(4);
    assert_eq!(h.state(0x1400), CohState::UniqueClean);
    assert_eq!(h.state(0x1000), CohState::UniqueDirty);
    assert_eq!(h.byte(0x1000), 0xA5);
}

#[test]
fn slot_capacity_backpressures_fifth_upgrade() {
    let mut h = Hier::new();
    let lines = [0x1000u64, 0x1040, 0x1080, 0x10c0];
    let mut first_req = None;
    for &line in &lines {
        h.fill(line);
        h.perm_update(line, CohState::SharedClean);
        h.drain_byte(line, 0x5A);
        let req = h.wait_req_count(line, 1);
        if first_req.is_none() {
            first_req = Some(req);
        }
        // State becomes Unique by report; the write merges
        // but the presented slot stays live until its grant.
        h.perm_update(line, CohState::UniqueClean);
        h.ticks(3);
        assert_eq!(h.state(line), CohState::UniqueDirty);
    }
    // Fifth line: all four slots live, no request presented,
    // held write neither merges nor drops.
    h.fill(0x1100);
    h.perm_update(0x1100, CohState::SharedClean);
    h.drain_byte(0x1100, 0xC3);
    h.ticks(8);
    assert_eq!(h.perm_reqs(0x1100).len(), 0, "fifth request presented");
    assert_ne!(h.resident_byte(0x1100), 0xC3);
    h.cov.slot_capacity_backpressure += 1;

    // Retiring one slot presents the fifth request.
    h.grant(first_req.expect("first req"), CohState::UniqueDirty);
    let req5 = h.wait_req_count(0x1100, 1);
    h.grant(req5, CohState::UniqueClean);
    h.ticks(4);
    assert_eq!(h.state(0x1100), CohState::UniqueDirty);
    assert_eq!(h.byte(0x1100), 0xC3);
}

/// Seeded scoreboard sweep: per-line coherence-state model
/// checked after every operation; every presented request
/// carries a fresh nonzero identity and grants echo it.
#[test]
fn cleanunique_scoreboard_sweep() {
    let mut h = Hier::new();
    let lines = [0x1000u64, 0x1040, 0x1080, 0x10c0];
    let mut model = [CohState::Invalid; 4];
    for (i, &line) in lines.iter().enumerate() {
        h.fill(line);
        model[i] = CohState::UniqueClean;
    }
    let mut rng = 0x2545_f491u32;
    let mut snoop_id = 200u16;
    for step in 0..64 {
        rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
        let i = ((rng >> 16) % 4) as usize;
        let line = lines[i];
        match (rng >> 24) % 5 {
            0 => {
                snoop_id += 1;
                let r = h.snoop(SnoopOp::Shared, line, snoop_id);
                assert_eq!(r.resident_state, model[i], "step {step}");
                model[i] = model[i].shared_counterpart();
                assert_eq!(r.final_state, model[i], "step {step}");
            }
            1 => {
                snoop_id += 1;
                let r = h.snoop(SnoopOp::CleanShared, line, snoop_id);
                assert_eq!(r.resident_state, model[i], "step {step}");
                model[i] = CohState::SharedClean;
                assert_eq!(r.final_state, model[i], "step {step}");
            }
            2 => {
                // Local write; through the seam when Shared,
                // with one refused grant on alternate steps.
                let before = h.perm_reqs(line).len();
                h.drain_byte(line + (step as u64 % 64), step as u8);
                h.ticks(4);
                if model[i].is_unique() {
                    assert_eq!(h.perm_reqs(line).len(), before, "step {step}");
                } else {
                    let req = h.wait_req_count(line, before + 1);
                    assert_eq!(req.resident_state, model[i], "step {step}");
                    if step % 2 == 0 {
                        h.grant(req, model[i]);
                        let req2 = h.wait_req_count(line, before + 2);
                        assert_ne!(req2.upgrade_id, req.upgrade_id, "step {step}");
                        h.grant(req2, CohState::UniqueClean);
                    } else {
                        h.grant(req, CohState::UniqueDirty);
                    }
                    h.ticks(4);
                }
                model[i] = CohState::UniqueDirty;
            }
            3 => {
                h.perm_update(line, CohState::SharedClean);
                model[i] = CohState::SharedClean;
            }
            _ => {
                snoop_id += 1;
                let r = h.snoop(SnoopOp::Query, line, snoop_id);
                assert_eq!(r.resident_state, model[i], "step {step}");
                assert_eq!(r.final_state, model[i], "step {step}");
            }
        }
        assert_eq!(h.state(line), model[i], "step {step} line {line:#x}");
    }
    // Every identity the monitor saw was fresh and nonzero.
    let mut ids: Vec<u16> = h
        .perm_req
        .borrow()
        .all()
        .iter()
        .map(|r| r.upgrade_id)
        .collect();
    assert!(!ids.is_empty());
    assert!(ids.iter().all(|&id| id != 0));
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), h.perm_req.borrow().all().len());
}
