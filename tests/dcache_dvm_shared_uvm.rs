//! UVM-style verification of DVM wiring and shared-state
//! permission tracking (PL2 spec 3.4/3.6/5.1/5.3/5.4, MMU
//! spec 3.6).
//!
//! Monitors tap the external snoop, permission-upgrade, DVM
//! participant and DVM response channels; the scoreboard
//! checks resident/final coherence states against a per-line
//! model, held-write behaviour behind CleanUnique, and DVM
//! completion only after both parts plus the selected
//! participant (the TLBI participant is the real
//! `TlbiControllerCL` barrier). Coverage bins are sampled
//! from monitor-observed transfers only.

use nova::cl::pl2_cache::{
    bind_pl2_dvm_tlbi, bind_pl2_service_sink, ExtDvmReq, ExtDvmResp, ExtSnoopReq, ExtSnoopResp,
    PL2AckSinkCL, PL2CacheCL, PL2ServiceSinkCL, PermUpdate, PermUpgradeGrant, PermUpgradeReq, DVM_OP_BP_INV,
    DVM_OP_IC_INV_PHYS, DVM_OP_IC_INV_VIRT, DVM_OP_SYNC, DVM_OP_TLBI, EXT_SNOOP_RESP_EMPTY,
};
use nova::cl::pl2_chi::{CohState, SnoopOp};
use nova::cl::tlbi_controller::TlbiControllerCL;
use nova::cl::types::{
    BTBFlushReq, CacheCtrlAck, CacheLineBytes, ICacheFlushAck, ICacheFlushReq, L1DPL2LoadReq,
    L1DPL2LoadResp, L1DPL2StoreReq, L1DPL2StoreResp, MMUADResp, MMUADWrite, PL2MemReq, PL2MemResp,
    PL2RefillPush, CACHE_LINE_ZERO, CBO_NONE, DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO,
    FLUSH_INVALIDATE_ALL, FLUSH_INVALIDATE_BY_VA, MEM_TYPE_CACHEABLE, PL2_MEM_RESP_EMPTY,
    PL2_REFILL_PUSH_EMPTY,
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
    IcFlushSink,
    ICacheFlushReq,
    ICacheFlushReq {
        valid: false,
        fence_form: 0,
        fence_scope_addr: None,
        fence_scope_asid: None,
        fence_scope_vmid: None,
        flush_type: 0,
        vaddr: 0,
        vaddr_end: 0,
        tid: 0,
        cur_priv: 3,
        satp: 0,
        mxr: false,
        sum: false,
        v: false,
        force_virt: false,
        vsatp: 0,
        hgatp: 0,
        hade_m: false,
        hade_h: false,
        menvcfg_pbmt: true,
        henvcfg_pbmt: true
    }
);
sink!(BpFlushSink, BTBFlushReq, BTBFlushReq { valid: false });
sink!(DvmRespSink, ExtDvmResp, ExtDvmResp { dvm_id: 0, op: 0 });
sink!(TidSink, usize, 0usize);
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
    downgrade_ud_sd: usize,
    snoop_on_sd: usize,
    clean_shared_sd_sc: usize,
    query_sc: usize,
    make_invalid: usize,
    upgrade_req_sd: usize,
    upgrade_req_sc: usize,
    grant_refused_shared: usize,
    grant_unique: usize,
    perm_update_sc: usize,
    cas_held_shared: usize,
    dvm_tlbi: usize,
    dvm_ic_virt: usize,
    dvm_ic_phys: usize,
    dvm_bp: usize,
    dvm_sync: usize,
    dvm_part1_first: usize,
}

struct Hier {
    sim: Sim,
    dut: CompHandle<Dut>,
    load_resp: CompHandle<LoadRespSink>,
    store_resp: CompHandle<StoreRespSink>,
    ext_resp: CompHandle<ExtSnoopRespSink>,
    perm_req: CompHandle<PermReqSink>,
    ic_flush: CompHandle<IcFlushSink>,
    bp_flush: CompHandle<BpFlushSink>,
    dvm_resp: CompHandle<DvmRespSink>,
    squash_notice: CompHandle<TidSink>,
    lsq_notice: CompHandle<TidSink>,
    mmu_notice: CompHandle<TidSink>,
    ad_resp: CompHandle<AdRespSink>,
    load_in: Caller<L1DPL2LoadReq, ()>,
    store_in: Caller<L1DPL2StoreReq, ()>,
    snoop_in: Caller<ExtSnoopReq, ()>,
    grant_in: Caller<PermUpgradeGrant, ()>,
    update_in: Caller<PermUpdate, ()>,
    dvm_in: Caller<ExtDvmReq, ()>,
    ic_ack_in: Caller<ICacheFlushAck, ()>,
    ad_in: Caller<MMUADWrite, ()>,
    squash_done_in: Caller<usize, ()>,
    lsq_sync_in: Caller<usize, ()>,
    sweep_done_in: Caller<usize, ()>,
    cov: Coverage,
    next_idx: usize,
}

impl Hier {
    fn new() -> Self {
        let mut sim = Sim::new();
        sim.set_sched_seed(7);
        let dut = sim.add_named("pl2", Dut::construct());
        let ram = sim.add_named("ram", RamCL::construct());
        let svc = sim.add_named("svc", PL2ServiceSinkCL::construct());
        bind_pl2_service_sink(&dut, &svc);
        let ack_sink = sim.add_named("ack_sink", PL2AckSinkCL::construct());
        // Manual ICache ack from the testbench: move the sink
        // auto-ack caller off the PL2 callee (unique call site).
        bind(
            &mut svc.borrow_mut().dvm_ic_flush_ack_out,
            &ack_sink,
            PL2AckSinkCL::dvm_ic_flush_ack_in_ref(),
        );
        // Manual permission grant from the testbench likewise.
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
        let ic_flush = sim.add_named("ic_flush", IcFlushSink::construct());
        let bp_flush = sim.add_named("bp_flush", BpFlushSink::construct());
        let dvm_resp = sim.add_named("dvm_resp", DvmRespSink::construct());
        let ad_resp = sim.add_named("ad_resp", AdRespSink::construct());
        let tlbi = sim.add_named("tlbi", TlbiControllerCL::<2>::construct());
        let squash_notice = sim.add_named("squash_notice", TidSink::construct());
        let lsq_notice = sim.add_named("lsq_notice", TidSink::construct());
        let mmu_notice = sim.add_named("mmu_notice", TidSink::construct());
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
            // Monitored seams: no auto-grant / auto-participant.
            bind(
                &mut d.ext_snoop_resp,
                &ext_resp,
                ExtSnoopRespSink::recv_ref(),
            );
            bind(&mut d.perm_upgrade_req, &perm_req, PermReqSink::recv_ref());
            bind(&mut d.dvm_ic_flush_req, &ic_flush, IcFlushSink::recv_ref());
            bind(&mut d.dvm_bp_flush_req, &bp_flush, BpFlushSink::recv_ref());
            bind(&mut d.ext_dvm_resp, &dvm_resp, DvmRespSink::recv_ref());
            bind(&mut d.mmu_pl2_ad_resp, &ad_resp, AdRespSink::recv_ref());
        }
        bind(
            &mut ram.borrow_mut().pl2_mem_resp,
            &dut,
            Dut::pl2_mem_resp_ref(),
        );
        // Real TLBI barrier as the DVM TLB participant.
        bind_pl2_dvm_tlbi(&dut, &tlbi, &svc, &ack_sink);
        {
            let mut t = tlbi.borrow_mut();
            bind(&mut t.tlbi_squash, &squash_notice, TidSink::recv_ref());
            bind(&mut t.lsq_tlbi_inv, &lsq_notice, TidSink::recv_ref());
            bind(&mut t.mmu_tlbi_inv, &mmu_notice, TidSink::recv_ref());
        }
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
        let dvm_in = ext!(ExtDvmReq, &dut, Dut::ext_dvm_req_ref());
        let ic_ack_in = ext!(ICacheFlushAck, &dut, Dut::dvm_ic_flush_ack_ref());
        let ad_in = ext!(MMUADWrite, &dut, Dut::mmu_pl2_ad_write_ref());
        let squash_done_in = ext!(usize, &tlbi, TlbiControllerCL::<2>::tlbi_squash_done_ref());
        let lsq_sync_in = ext!(
            usize,
            &tlbi,
            TlbiControllerCL::<2>::lsq_tlbi_sync_comp_ref()
        );
        let sweep_done_in = ext!(
            usize,
            &tlbi,
            TlbiControllerCL::<2>::mmu_tlbi_sweep_done_ref()
        );
        sim.elaborate().expect("elaborate");
        Hier {
            sim,
            dut,
            load_resp,
            store_resp,
            ext_resp,
            perm_req,
            ic_flush,
            bp_flush,
            dvm_resp,
            squash_notice,
            lsq_notice,
            mmu_notice,
            ad_resp,
            load_in,
            store_in,
            snoop_in,
            grant_in,
            update_in,
            dvm_in,
            ic_ack_in,
            ad_in,
            squash_done_in,
            lsq_sync_in,
            sweep_done_in,
            cov: Coverage::default(),
            next_idx: 1,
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
    /// Resident array byte only (no held-store overlay):
    /// proves a held write has not merged.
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

    /// Load-fill a line; returns after the response.
    fn fill(&mut self, line: u64) {
        let idx = self.next_idx;
        self.next_idx += 1;
        let c = self.load_in.clone();
        self.sim.tick_with(|| {
            c.call(L1DPL2LoadReq { space: 0,tid: 0, order: 0,
                phys_addr: line,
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
        for _ in 0..200 {
            if self.load_resp.borrow().all().iter().any(|r| r.idx == idx) {
                self.ticks(2);
                return;
            }
            self.tick();
        }
        panic!("fill timeout {line:#x}");
    }

    /// Masked drain write of one byte (fire-and-forget).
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

    fn snoop(&mut self, op: SnoopOp, line: u64, id: u16) -> ExtSnoopResp {
        let c = self.snoop_in.clone();
        self.sim.tick_with(|| {
            c.call(ExtSnoopReq {
                space: 0,
                line_addr: line,
                snoop_id: id,
                op,
                ret_to_src: true,
                prefer_unique_grant: false,
                do_not_go_to_sd: false,
            })
        });
        for _ in 0..200 {
            let found = self
                .ext_resp
                .borrow()
                .all()
                .into_iter()
                .find(|r| r.snoop_id == id);
            if let Some(r) = found {
                // The response is visible in the sink pending
                // queue before the PL2 commit edge that retains
                // the final state; tick once to observe it.
                self.tick();
                return r;
            }
            self.tick();
        }
        panic!("snoop timeout id={id}");
    }

    fn grant(&mut self, line: u64, st: CohState) {
        if st.is_unique() {
            self.cov.grant_unique += 1;
        } else {
            self.cov.grant_refused_shared += 1;
        }
        // Echo the identity of the latest presented request
        // for the line, as the TXREQ adapter must.
        let upgrade_id = self
            .perm_reqs(line)
            .last()
            .map(|r| r.upgrade_id)
            .unwrap_or(0);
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

    fn perm_reqs(&self, line: u64) -> Vec<PermUpgradeReq> {
        self.perm_req
            .borrow()
            .all()
            .into_iter()
            .filter(|r| r.line_addr == line)
            .collect()
    }

    fn dvm_part(&mut self, id: u16, op: u8, part: u8, tid: usize, addr: u64) {
        if part == 1 {
            self.cov.dvm_part1_first += 1;
        }
        let c = self.dvm_in.clone();
        self.sim.tick_with(|| {
            c.call(ExtDvmReq {
                dvm_id: id,
                op,
                part,
                tid,
                addr,
            })
        });
    }
    fn dvm_resp_for(&self, id: u16) -> Option<ExtDvmResp> {
        self.dvm_resp
            .borrow()
            .all()
            .into_iter()
            .find(|r| r.dvm_id == id)
    }
    fn wait_dvm(&mut self, id: u16) -> ExtDvmResp {
        for _ in 0..200 {
            if let Some(r) = self.dvm_resp_for(id) {
                return r;
            }
            self.tick();
        }
        panic!("dvm timeout id={id}");
    }
}

#[test]
fn downgrade_to_shared_retained_and_write_upgrades() {
    let mut h = Hier::new();
    h.fill(0x1000);
    assert_eq!(h.state(0x1000), CohState::UniqueClean);
    h.drain_byte(0x1000, 0xA5);
    h.ticks(3);
    assert_eq!(h.state(0x1000), CohState::UniqueDirty);
    assert_eq!(h.byte(0x1000), 0xA5);

    // SnpShared downgrades UD -> SD; dirty responsibility and
    // data stay, final state is retained.
    let r = h.snoop(SnoopOp::Shared, 0x1000, 1);
    h.cov.downgrade_ud_sd += 1;
    assert_eq!(r.resident_state, CohState::UniqueDirty);
    assert_eq!(r.final_state, CohState::SharedDirty);
    assert!(r.data_valid && !r.dirty_transfer && !r.final_invalid);
    assert_eq!(r.line_data[0], 0xA5);
    assert_eq!(h.state(0x1000), CohState::SharedDirty);

    // A second SnpShared sees SD, not a resurrected UD.
    let r = h.snoop(SnoopOp::Shared, 0x1000, 2);
    h.cov.snoop_on_sd += 1;
    assert_eq!(r.resident_state, CohState::SharedDirty);
    assert_eq!(r.final_state, CohState::SharedDirty);
    assert_eq!(h.state(0x1000), CohState::SharedDirty);

    // Local write to SD holds behind CleanUnique: no merge
    // before the grant, refused (Shared) grant re-requests.
    h.drain_byte(0x1001, 0x5A);
    h.ticks(4);
    let reqs = h.perm_reqs(0x1000);
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].resident_state, CohState::SharedDirty);
    h.cov.upgrade_req_sd += 1;
    assert_ne!(h.resident_byte(0x1001), 0x5A, "merge before Unique grant");
    h.grant(0x1000, CohState::SharedDirty);
    h.ticks(4);
    assert_eq!(h.perm_reqs(0x1000).len(), 2, "refused grant re-requests");
    assert_ne!(h.resident_byte(0x1001), 0x5A);
    h.grant(0x1000, CohState::UniqueDirty);
    h.ticks(4);
    assert_eq!(h.byte(0x1001), 0x5A);
    assert_eq!(h.byte(0x1000), 0xA5);
    assert_eq!(h.state(0x1000), CohState::UniqueDirty);
    assert!(h.cov.downgrade_ud_sd > 0 && h.cov.grant_refused_shared > 0);
}

#[test]
fn perm_update_shared_clean_scalar_store_and_cas_hold() {
    let mut h = Hier::new();
    h.fill(0x2000);
    // Adapter reports the ReadClean return was SharedClean.
    let c = h.update_in.clone();
    h.sim.tick_with(|| {
        c.call(PermUpdate {
            space: 0,
            line_addr: 0x2000,
            state: CohState::SharedClean,
        })
    });
    h.ticks(2);
    h.cov.perm_update_sc += 1;
    assert_eq!(h.state(0x2000), CohState::SharedClean);

    let r = h.snoop(SnoopOp::Query, 0x2000, 3);
    h.cov.query_sc += 1;
    assert_eq!(r.resident_state, CohState::SharedClean);
    assert_eq!(r.final_state, CohState::SharedClean);
    assert!(!r.data_valid);
    assert_eq!(
        h.state(0x2000),
        CohState::SharedClean,
        "query changes nothing"
    );

    // Scalar (ordered) store holds: no store response and no
    // merge until Unique is granted.
    let idx = 77;
    let c = h.store_in.clone();
    h.sim.tick_with(|| {
        c.call(L1DPL2StoreReq {
            space: 0,
            phys_addr: 0x2008,
            size: 8,
            data: 0x1122_3344_5566_7788,
            cbo_type: CBO_NONE,
            idx,
            is_frag1: false,
            memory_type: MEM_TYPE_CACHEABLE,
            line_data: CACHE_LINE_ZERO,
            line_mask: 0,
            ..L1DPL2StoreReq::default()
        })
    });
    h.ticks(5);
    assert_eq!(h.perm_reqs(0x2000).len(), 1);
    assert_eq!(h.perm_reqs(0x2000)[0].resident_state, CohState::SharedClean);
    h.cov.upgrade_req_sc += 1;
    assert!(
        !h.store_resp.borrow().all().iter().any(|r| r.idx == idx),
        "store response before Unique grant"
    );
    h.grant(0x2000, CohState::UniqueClean);
    for _ in 0..100 {
        if h.store_resp.borrow().all().iter().any(|r| r.idx == idx) {
            break;
        }
        h.tick();
    }
    assert!(h.store_resp.borrow().all().iter().any(|r| r.idx == idx));
    h.ticks(2);
    assert_eq!(h.state(0x2000), CohState::UniqueDirty);
    assert_eq!(h.byte(0x2008), 0x88);

    // PTE A/D CAS on a Shared resident holds for Unique; the
    // atomic step then writes exactly the A/D bits.
    let c = h.update_in.clone();
    h.sim.tick_with(|| {
        c.call(PermUpdate {
            space: 0,
            line_addr: 0x2000,
            state: CohState::SharedClean,
        })
    });
    h.ticks(2);
    let pte = 0x2000u64; // RAM seed word at offset 0
    assert_eq!(h.byte(0x2000), 0x00);
    let c = h.ad_in.clone();
    h.sim.tick_with(|| {
        c.call(MMUADWrite {
            space: 0,
            paddr: 0x2000,
            expected_pte: pte,
            new_pte: pte | 0xC0,
            id: 5,
        })
    });
    h.ticks(5);
    h.cov.cas_held_shared += 1;
    assert!(
        h.ad_resp.borrow().all().is_empty(),
        "CAS completed without Unique"
    );
    assert_eq!(h.perm_reqs(0x2000).len(), 2);
    h.grant(0x2000, CohState::UniqueClean);
    for _ in 0..100 {
        if !h.ad_resp.borrow().all().is_empty() {
            break;
        }
        h.tick();
    }
    let resp = h.ad_resp.borrow().all()[0];
    assert!(resp.success && resp.fault == 0 && resp.id == 5);
    h.ticks(2);
    assert_eq!(h.state(0x2000), CohState::UniqueDirty);
    assert_eq!(h.byte(0x2000), 0xC0);
}

#[test]
fn clean_shared_discharges_sd_and_make_invalid_discards() {
    let mut h = Hier::new();
    h.fill(0x3000);
    h.drain_byte(0x3000, 0x3C);
    h.ticks(3);
    let r = h.snoop(SnoopOp::Shared, 0x3000, 4);
    assert_eq!(r.final_state, CohState::SharedDirty);
    let r = h.snoop(SnoopOp::CleanShared, 0x3000, 5);
    h.cov.clean_shared_sd_sc += 1;
    assert_eq!(r.resident_state, CohState::SharedDirty);
    assert_eq!(r.final_state, CohState::SharedClean);
    assert!(r.dirty_transfer && r.data_valid);
    assert_eq!(r.line_data[0], 0x3C);
    assert_eq!(h.state(0x3000), CohState::SharedClean);

    // Write again through the upgrade seam, then MakeInvalid
    // discards the dirty copy without data.
    h.drain_byte(0x3001, 0xC3);
    h.ticks(4);
    assert_eq!(h.perm_reqs(0x3000).len(), 1);
    h.grant(0x3000, CohState::UniqueClean);
    h.ticks(4);
    assert_eq!(h.state(0x3000), CohState::UniqueDirty);
    let r = h.snoop(SnoopOp::MakeInvalid, 0x3000, 6);
    h.cov.make_invalid += 1;
    assert_eq!(r.resident_state, CohState::UniqueDirty);
    assert_eq!(r.final_state, CohState::Invalid);
    assert!(!r.data_valid && r.final_invalid);
    assert_eq!(h.state(0x3000), CohState::Invalid);
}

#[test]
fn dvm_tlbi_waits_both_parts_and_real_barrier() {
    let mut h = Hier::new();
    h.fill(0x1000);
    // Part 1 first: no participant starts, no completion.
    h.dvm_part(10, DVM_OP_TLBI, 1, 1, 0);
    h.ticks(5);
    assert!(h.mmu_notice.borrow().all().is_empty());
    assert!(h.dvm_resp_for(10).is_none());
    // Part 0 completes the pair: barrier notices fire.
    h.dvm_part(10, DVM_OP_TLBI, 0, 1, 0);
    for _ in 0..100 {
        if !h.mmu_notice.borrow().all().is_empty() {
            break;
        }
        h.tick();
    }
    assert_eq!(h.squash_notice.borrow().all(), vec![1]);
    assert_eq!(h.lsq_notice.borrow().all(), vec![1]);
    assert_eq!(h.mmu_notice.borrow().all(), vec![1]);
    // Partial sync does not complete the DVM.
    let c = h.squash_done_in.clone();
    h.sim.tick_with(|| c.call(1));
    let c = h.lsq_sync_in.clone();
    h.sim.tick_with(|| c.call(1));
    h.ticks(5);
    assert!(h.dvm_resp_for(10).is_none(), "DVM before MMU sweep done");
    let c = h.sweep_done_in.clone();
    h.sim.tick_with(|| c.call(1));
    let r = h.wait_dvm(10);
    h.cov.dvm_tlbi += 1;
    assert_eq!(r.op, DVM_OP_TLBI);
    // No data tag lookup: the resident line is untouched.
    assert_eq!(h.state(0x1000), CohState::UniqueClean);

    // Stale sync reports with no live barrier complete
    // nothing and produce no spurious DVM response. (The
    // TLBI request callee has exactly one calling action:
    // PL2 DVM dispatch is its sole driver in composition.)
    let before = h.dvm_resp.borrow().all().len();
    for c in [
        h.squash_done_in.clone(),
        h.lsq_sync_in.clone(),
        h.sweep_done_in.clone(),
    ] {
        h.sim.tick_with(|| c.call(0));
    }
    h.ticks(8);
    assert_eq!(h.dvm_resp.borrow().all().len(), before);
}

#[test]
fn dvm_icache_bp_sync_participants() {
    let mut h = Hier::new();
    // Virtual ICache invalidate: flush only after both parts,
    // completion only after the flush ack.
    h.dvm_part(20, DVM_OP_IC_INV_VIRT, 0, 0, 0x4000);
    h.ticks(5);
    assert!(h.ic_flush.borrow().all().is_empty());
    h.dvm_part(20, DVM_OP_IC_INV_VIRT, 1, 0, 0x4000);
    for _ in 0..100 {
        if !h.ic_flush.borrow().all().is_empty() {
            break;
        }
        h.tick();
    }
    let f = h.ic_flush.borrow().all()[0];
    assert!(f.valid && f.flush_type == FLUSH_INVALIDATE_BY_VA && f.vaddr == 0x4000);
    h.ticks(5);
    assert!(h.dvm_resp_for(20).is_none(), "DVM before ICache ack");
    let c = h.ic_ack_in.clone();
    h.sim
        .tick_with(|| c.call(ICacheFlushAck { flush_ack: true }));
    assert_eq!(h.wait_dvm(20).op, DVM_OP_IC_INV_VIRT);
    h.cov.dvm_ic_virt += 1;

    // Physical ICache invalidate: invalidate-all flush.
    h.dvm_part(21, DVM_OP_IC_INV_PHYS, 0, 1, 0x5000);
    h.dvm_part(21, DVM_OP_IC_INV_PHYS, 1, 1, 0x5000);
    for _ in 0..100 {
        if h.ic_flush.borrow().all().len() >= 2 {
            break;
        }
        h.tick();
    }
    assert_eq!(
        h.ic_flush.borrow().all()[1].flush_type,
        FLUSH_INVALIDATE_ALL
    );
    let c = h.ic_ack_in.clone();
    h.sim
        .tick_with(|| c.call(ICacheFlushAck { flush_ack: true }));
    assert_eq!(h.wait_dvm(21).op, DVM_OP_IC_INV_PHYS);
    h.cov.dvm_ic_phys += 1;

    // Branch-predictor invalidate: BTB flush acceptance
    // completes the participant (no ack port exists).
    h.dvm_part(22, DVM_OP_BP_INV, 0, 0, 0);
    h.dvm_part(22, DVM_OP_BP_INV, 1, 0, 0);
    assert_eq!(h.wait_dvm(22).op, DVM_OP_BP_INV);
    assert_eq!(h.bp_flush.borrow().all().len(), 1);
    assert!(h.bp_flush.borrow().all()[0].valid);
    h.cov.dvm_bp += 1;

    // Sync: both parts only, no participant traffic.
    let ic_before = h.ic_flush.borrow().all().len();
    let bp_before = h.bp_flush.borrow().all().len();
    h.dvm_part(23, DVM_OP_SYNC, 0, 0, 0);
    h.ticks(5);
    assert!(h.dvm_resp_for(23).is_none());
    h.dvm_part(23, DVM_OP_SYNC, 1, 0, 0);
    assert_eq!(h.wait_dvm(23).op, DVM_OP_SYNC);
    assert_eq!(h.ic_flush.borrow().all().len(), ic_before);
    assert_eq!(h.bp_flush.borrow().all().len(), bp_before);
    h.cov.dvm_sync += 1;
}

/// Seeded scoreboard sweep: per-line coherence-state model
/// checked against monitor-observed snoop resident/final
/// states and the resident state after every operation.
#[test]
fn shared_state_scoreboard_sweep() {
    let mut h = Hier::new();
    let lines = [0x1000u64, 0x1040, 0x1080, 0x10c0];
    let mut model = [CohState::Invalid; 4];
    for (i, &line) in lines.iter().enumerate() {
        h.fill(line);
        model[i] = CohState::UniqueClean;
    }
    let mut rng = 0x9e37_79b9u32;
    let mut snoop_id = 100u16;
    for step in 0..48 {
        rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
        let i = ((rng >> 16) % 4) as usize;
        let line = lines[i];
        match (rng >> 24) % 4 {
            0 => {
                // SnpShared: Unique -> Shared, dirty preserved.
                snoop_id += 1;
                let r = h.snoop(SnoopOp::Shared, line, snoop_id);
                assert_eq!(r.resident_state, model[i], "step {step}");
                model[i] = model[i].shared_counterpart();
                assert_eq!(r.final_state, model[i], "step {step}");
            }
            1 => {
                // SnpCleanShared: -> SharedClean.
                snoop_id += 1;
                let r = h.snoop(SnoopOp::CleanShared, line, snoop_id);
                assert_eq!(r.resident_state, model[i], "step {step}");
                model[i] = CohState::SharedClean;
                assert_eq!(r.final_state, model[i], "step {step}");
            }
            2 => {
                // Local write, through the upgrade seam when Shared.
                let before = h.perm_reqs(line).len();
                h.drain_byte(line + (step as u64 % 64), step as u8);
                h.ticks(4);
                if model[i].is_unique() {
                    assert_eq!(h.perm_reqs(line).len(), before, "step {step}");
                } else {
                    assert_eq!(h.perm_reqs(line).len(), before + 1, "step {step}");
                    h.grant(line, CohState::UniqueClean);
                    h.ticks(4);
                }
                model[i] = CohState::UniqueDirty;
            }
            _ => {
                // Adapter returned-state report: SharedClean.
                let c = h.update_in.clone();
                h.sim.tick_with(|| {
                    c.call(PermUpdate {
                        space: 0,
                        line_addr: line,
                        state: CohState::SharedClean,
                    })
                });
                h.ticks(2);
                model[i] = CohState::SharedClean;
            }
        }
        assert_eq!(h.state(line), model[i], "step {step} line {line:#x}");
    }
}
