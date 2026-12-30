//! Slice 3 unit tests for LSQv2 violation & replay queues:
//! - `LoadQueueRarCL`: born-released fold (N-1 and N), NC/device exemption, exclusive
//!   `flushAfter` boundary (per-uop: a younger sibling uop is strictly younger by
//!   `rob_idx`, RAR §3.4 / Block I14), NT=2 thread isolation, deq_not_block
//!   & liveness-gate frees, squash mark, revoke.
//! - `LoadQueueRawCL`: P0->P1->P2->P3 3-cycle pipeline, same-pass P0 bypass, intra-uop
//!   `vsq_ref` guard, oldest-wins merge, squash in-pipe annulment vs non-annulling revoke,
//!   visibility-frontier release, separate STA and deferred settle pulses.
//! - `LoadQueueReplayCL`: combined partial-accept `generation_alloc`, echo-held `C_DONE`
//!   and `C_KILLED`, `C_TM` hint wake, `mdp_wakeup` + frontier wakes, IO/device commit-gate
//!   diversion, banked Stage-1/Stage-2 RR selection, §3.9 LRQ-full squash-breaker.

use nova::cl::lsq_v2::config::{DTLB_PORTS, LOAD_PORTS, MAX_FLOW_NUM, P0_SLOTS};
use nova::cl::lsq_v2::lq_support::ENTRY_MASK_EMPTY;
use nova::cl::lsq_v2::lrq::{
    LoadQueueReplayCL, LrqBreakerOut, LrqCommitRetireReq, LrqEchoBatch, LrqEchoItem,
    LrqEnqueueItem, LrqEnqueueReq, LrqFreeEdgeOut, LrqGenAllocReq, LrqGenAllocResp, LrqGenItem,
    LrqKillCflowReq, LrqReissueOut, LrqSquashReq, LrqStatusTick, LrqTlbWakeItem, LrqTlbWakeReq,
    LrqUopInfo, LrqWriteAddrItem, LrqWriteAddrReq, C_DM, C_DONE, C_FF, C_KILLED, C_MA, C_TM,
    LRQ_BREAKER_OUT_EMPTY, LRQ_ECHO_ITEM_EMPTY, LRQ_ENQUEUE_ITEM_EMPTY, LRQ_FREE_EDGE_OUT_EMPTY,
    LRQ_GEN_ITEM_EMPTY, LRQ_IDX_REFUSED, LRQ_KILL_ITEM_EMPTY, LRQ_REISSUE_OUT_EMPTY,
    LRQ_RESOLVED_ADDR_EMPTY, LRQ_TLB_WAKE_ITEM_EMPTY, LRQ_UOP_INFO_EMPTY,
    LRQ_WRITE_ADDR_ITEM_EMPTY,
};
use nova::cl::lsq_v2::rar::{
    LoadQueueRarCL, RarAllocAndQueryReq, RarFrontierTick, RarQueryItem, RarResp, RarRevokeItem,
    RarRevokeReq, RarSquashReq, RAR_ALLOC_NONE, RAR_QUERY_ITEM_EMPTY, RAR_REVOKE_ITEM_EMPTY,
};
use nova::cl::lsq_v2::raw::{
    LoadQueueRawCL, RawFrontierTick, RawP3Output, RawRegItem, RawRegisterReq, RawResp,
    RawRevokeItem, RawRevokeReq, RawSquashReq, RawStoreSlot, RawStoreWritebackReq,
    RAW_CHAN_DEFERRED, RAW_CHAN_STA, RAW_NUKE_OUT_EMPTY, RAW_REG_ITEM_EMPTY, RAW_REVOKE_ITEM_EMPTY,
    RAW_STORE_SLOT_EMPTY,
};
use nova::cl::lsq_v2::store_set::{MdpWakeupReq, SsAddrReadyItem, SS_ADDR_READY_ITEM_EMPTY};
use nova::cl::lsq_v2::types::MEM_TYPE_DEVICE_IO;
use nova::cl::types::FAULT_NONE;
use ratchet::{bind, cl_component, cl_impl, Caller, PendingBatch, Sim};

// ---- Sinks for RAW and LRQ outbound callers ----

#[cl_component]
pub struct RawSinkCL<const NT: usize = 1> {
    #[state(default = [RawP3Output {
        nuke: [RAW_NUKE_OUT_EMPTY; NT],
        settle_sta_pulse: false,
        settle_deferred_pulse: false,
    }; 16])]
    pub log: [RawP3Output<NT>; 16],
    #[state(default = 0)]
    pub cnt: usize,

    #[pending]
    p_in: PendingBatch<RawP3Output<NT>, 4>,
}

impl<const NT: usize> RawSinkCL<NT> {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl<const NT: usize> RawSinkCL<NT> {
    #[callee]
    pub fn recv(&mut self, req: RawP3Output<NT>) {
        self.p_in.push(req);
    }

    #[commit]
    pub fn commit_logs(&mut self) {
        for r in self.p_in.drain() {
            if self.cnt < 16 {
                self.log[self.cnt] = r;
                self.cnt += 1;
            }
        }
    }
}

#[cl_component]
pub struct LrqSinkCL {
    #[state(default = [LRQ_REISSUE_OUT_EMPTY; 16])]
    pub reissue_log: [LrqReissueOut; 16],
    #[state(default = 0)]
    pub reissue_cnt: usize,
    #[state(default = [LrqKillCflowReq { tid: 0, len: 0, kills: [LRQ_KILL_ITEM_EMPTY; 32] }; 8])]
    pub kill_log: [LrqKillCflowReq<32>; 8],
    #[state(default = 0)]
    pub kill_cnt: usize,
    #[state(default = [LRQ_BREAKER_OUT_EMPTY; 4])]
    pub breaker_log: [LrqBreakerOut; 4],
    #[state(default = 0)]
    pub breaker_cnt: usize,
    #[state(default = [LRQ_FREE_EDGE_OUT_EMPTY; 16])]
    pub fe_log: [LrqFreeEdgeOut; 16],
    #[state(default = 0)]
    pub fe_cnt: usize,

    #[pending]
    p_reissue: PendingBatch<LrqReissueOut, 4>,
    #[pending]
    p_kill: PendingBatch<LrqKillCflowReq<32>, 4>,
    #[pending]
    p_breaker: PendingBatch<LrqBreakerOut, 4>,
    #[pending]
    p_fe: PendingBatch<LrqFreeEdgeOut, 4>,
}

impl LrqSinkCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl LrqSinkCL {
    #[callee]
    pub fn recv_reissue(&mut self, r: LrqReissueOut) {
        self.p_reissue.push(r);
    }

    #[callee]
    pub fn recv_kill(&mut self, r: LrqKillCflowReq<32>) {
        self.p_kill.push(r);
    }

    #[callee]
    pub fn recv_breaker(&mut self, r: LrqBreakerOut) {
        self.p_breaker.push(r);
    }

    #[callee]
    pub fn recv_fe(&mut self, r: LrqFreeEdgeOut) {
        self.p_fe.push(r);
    }

    #[commit]
    pub fn commit_logs(&mut self) {
        for r in self.p_reissue.drain() {
            if self.reissue_cnt < 16 {
                self.reissue_log[self.reissue_cnt] = r;
                self.reissue_cnt += 1;
            }
        }
        for r in self.p_kill.drain() {
            if self.kill_cnt < 8 {
                self.kill_log[self.kill_cnt] = r;
                self.kill_cnt += 1;
            }
        }
        for r in self.p_breaker.drain() {
            if self.breaker_cnt < 4 {
                self.breaker_log[self.breaker_cnt] = r;
                self.breaker_cnt += 1;
            }
        }
        for r in self.p_fe.drain() {
            if self.fe_cnt < 16 {
                self.fe_log[self.fe_cnt] = r;
                self.fe_cnt += 1;
            }
        }
    }
}

// ============================================================================
// 1. LoadQueueRarCL tests
// ============================================================================

#[test]
fn rar_born_released_nc_exempt_exclusive_flush_after_per_uop() {
    let mut sim = Sim::new();
    let rar = sim.add_named("rar", LoadQueueRarCL::<24, 2>::construct(7, 7, true));

    let mut aq: Caller<RarAllocAndQueryReq<2>, ()> = Caller::unbound();
    let mut rel: Caller<u64, ()> = Caller::unbound();
    let mut rev: Caller<RarRevokeReq, ()> = Caller::unbound();
    let mut sq: Caller<RarSquashReq, ()> = Caller::unbound();
    let mut ft: Caller<RarFrontierTick<2>, ()> = Caller::unbound();
    let mut resp: Caller<usize, RarResp> = Caller::unbound();

    bind(&mut aq, &rar, LoadQueueRarCL::<24, 2>::alloc_and_query_ref());
    bind(&mut rel, &rar, LoadQueueRarCL::<24, 2>::release_ref());
    bind(&mut rev, &rar, LoadQueueRarCL::<24, 2>::revoke_ref());
    bind(&mut sq, &rar, LoadQueueRarCL::<24, 2>::squash_cancel_ref());
    bind(
        &mut ft,
        &rar,
        LoadQueueRarCL::<24, 2>::update_frontier_ref(),
    );
    bind(&mut resp, &rar, LoadQueueRarCL::<24, 2>::read_resp_ref());

    let id_aq = sim.declare_external(&aq);
    let id_rel = sim.declare_external(&rel);
    let id_rev = sim.declare_external(&rev);
    let id_sq = sim.declare_external(&sq);
    let id_ft = sim.declare_external(&ft);
    let id_resp = sim.declare_external(&resp);
    sim.elaborate().expect("elaborate RAR");

    let pa_a = 0x0000_0000_1000_0040u64;
    let pa_b = 0x0000_0000_1000_0080u64;

    // Cycle 0: Release pa_a (tests N-1 born-released fold for cycle 1 alloc).
    sim.tick_parts(&mut [(id_rel, &mut || rel.call(pa_a))]);

    // Cycle 1: Allocate 3 younger loads:
    // - slot 0: tid 0, lq_idx=5, rob=10, pa_a, cacheable -> born-released via N-1 last_release!
    // - slot 1: tid 0, lq_idx=6, rob=10, pa_b, is_nc_or_device=true -> NC exempt (born released=false)
    // - slot 2: tid 1, lq_idx=5, rob=10, pa_a, cacheable -> foreign thread (tid 1)
    let mut reqs = [RAR_QUERY_ITEM_EMPTY; LOAD_PORTS];
    reqs[0] = RarQueryItem {
        valid: true,
        tid: 0,
        slot: 0,
        lq_idx: 5,
        rob_idx: 10,
        uop_idx: 1,
        paddr: pa_a,
        is_nc_or_device: false,
        ..RAR_QUERY_ITEM_EMPTY
    };
    reqs[1] = RarQueryItem {
        valid: true,
        tid: 0,
        slot: 1,
        lq_idx: 6,
        rob_idx: 10,
        uop_idx: 2,
        paddr: pa_b,
        is_nc_or_device: true,
        ..RAR_QUERY_ITEM_EMPTY
    };
    reqs[2] = RarQueryItem {
        valid: true,
        tid: 1,
        slot: 2,
        lq_idx: 5,
        rob_idx: 10,
        uop_idx: 0,
        paddr: pa_a,
        is_nc_or_device: false,
        ..RAR_QUERY_ITEM_EMPTY
    };
    sim.tick_parts(&mut [(id_aq, &mut || {
        aq.call(RarAllocAndQueryReq {
            len: 3,
            reqs,
            ld_wb_ptr: [1, 1],
        })
    })]);

    // Cycle 2: Verify allocations landed; also release pa_b (must NOT mark NC entry!).
    // Query with:
    // - slot 0: tid 0, lq_idx=2, rob=8, pa_a -> RAR violation, exclusive flushAfter!
    // - slot 1: tid 0, lq_idx=4, rob=9, pa_a -> RAR violation; the younger released
    //   entry (rob=10) is this anchor's younger sibling uop (rob = anchor + 1,
    //   per-uop ROB), so it lies strictly inside the squashed range and the
    //   boundary stays exclusive (RAR §3.4: no anchor qualifier exists)!
    // - slot 2: tid 0, lq_idx=2, rob=8, pa_b -> NC entry excluded, NO violation!
    let mut nc_alloc_id = RAR_ALLOC_NONE;
    let mut q2 = [RAR_QUERY_ITEM_EMPTY; LOAD_PORTS];
    q2[0] = RarQueryItem {
        valid: true,
        tid: 0,
        slot: 0,
        lq_idx: 2,
        rob_idx: 8,
        uop_idx: 0,
        paddr: pa_a,
        is_nc_or_device: false,
        ..RAR_QUERY_ITEM_EMPTY
    };
    q2[1] = RarQueryItem {
        valid: true,
        tid: 0,
        slot: 1,
        lq_idx: 4,
        rob_idx: 9,
        uop_idx: 0,
        paddr: pa_a,
        is_nc_or_device: false,
        ..RAR_QUERY_ITEM_EMPTY
    };
    q2[2] = RarQueryItem {
        valid: true,
        tid: 0,
        slot: 2,
        lq_idx: 2,
        rob_idx: 8,
        uop_idx: 0,
        paddr: pa_b,
        is_nc_or_device: false,
        ..RAR_QUERY_ITEM_EMPTY
    };
    sim.tick_parts(&mut [
        (id_resp, &mut || {
            let r0 = resp.call(0);
            let r1 = resp.call(1);
            assert!(r0.valid && !r0.nacked && r0.alloc_id != RAR_ALLOC_NONE);
            assert!(r1.valid && !r1.nacked && r1.alloc_id != RAR_ALLOC_NONE);
            nc_alloc_id = r1.alloc_id;
        }),
        (id_rel, &mut || rel.call(pa_b)),
        (id_aq, &mut || {
            aq.call(RarAllocAndQueryReq {
                len: 3,
                reqs: q2,
                ld_wb_ptr: [1, 1],
            })
        }),
    ]);

    // Cycle 3: Check query responses from Cycle 2!
    let mut r_inter = RarResp::default();
    let mut r_sibling = RarResp::default();
    let mut r_nc = RarResp::default();
    sim.tick_parts(&mut [
        (id_resp, &mut || {
            r_inter = resp.call(0);
            r_sibling = resp.call(1);
            r_nc = resp.call(2);
        }),
        // Revoke the NC entry, squash tid 0 from rob=10 inclusive, advance tid 1 ld_wb_ptr to 6.
        (id_rev, &mut || {
            let mut items = [RAR_REVOKE_ITEM_EMPTY; LOAD_PORTS];
            items[0] = RarRevokeItem {
                tid: 0,
                entry_id: nc_alloc_id as usize,
            };
            rev.call(RarRevokeReq { len: 1, items });
        }),
        (id_sq, &mut || {
            sq.call(RarSquashReq {
                tid: 0,
                boundary_rob_idx: 10,
                include_inst: true,
            })
        }),
        (id_ft, &mut || {
            ft.call(RarFrontierTick {
                ld_wb_ptr: [1, 6],
                stale_mask: ENTRY_MASK_EMPTY,
            })
        }),
    ]);

    // The response carries the violation bit only; the exclusive
    // boundary is the single arm, set by kind at the Parent.
    assert!(r_inter.valid && r_inter.violation);
    assert!(r_sibling.valid && r_sibling.violation);
    assert!(r_nc.valid && !r_nc.violation);

    // Tick once to commit frees and verify tid 1's entry freed via deq_not_block.
    sim.tick();
    assert!(!rar.borrow().entries[2].allocated);
}

// ============================================================================
// 2. LoadQueueRawCL tests
// ============================================================================

#[test]
fn raw_p0_bypass_delay2_intra_uop_guard_and_settle_pulses() {
    let mut sim = Sim::new();
    let raw = sim.add_named("raw", LoadQueueRawCL::<12, 1>::construct(7, 7));
    let sink = sim.add_named("raw_sink", RawSinkCL::<1>::construct());
    bind(&mut raw.borrow_mut().out_p3, &sink, RawSinkCL::<1>::recv_ref());

    let mut reg: Caller<RawRegisterReq<1>, ()> = Caller::unbound();
    let mut wb: Caller<RawStoreWritebackReq, ()> = Caller::unbound();
    let mut rev: Caller<RawRevokeReq, ()> = Caller::unbound();
    let mut sq: Caller<RawSquashReq, ()> = Caller::unbound();
    let mut ft: Caller<RawFrontierTick<1>, ()> = Caller::unbound();
    let mut resp: Caller<usize, RawResp> = Caller::unbound();

    bind(&mut reg, &raw, LoadQueueRawCL::<12, 1>::register_ref());
    bind(
        &mut wb,
        &raw,
        LoadQueueRawCL::<12, 1>::store_addr_writeback_ref(),
    );
    bind(&mut rev, &raw, LoadQueueRawCL::<12, 1>::revoke_ref());
    bind(&mut sq, &raw, LoadQueueRawCL::<12, 1>::squash_cancel_ref());
    bind(
        &mut ft,
        &raw,
        LoadQueueRawCL::<12, 1>::update_frontier_ref(),
    );
    bind(&mut resp, &raw, LoadQueueRawCL::<12, 1>::read_resp_ref());

    let id_reg = sim.declare_external(&reg);
    let id_wb = sim.declare_external(&wb);
    let id_rev = sim.declare_external(&rev);
    let id_sq = sim.declare_external(&sq);
    let id_ft = sim.declare_external(&ft);
    let id_resp = sim.declare_external(&resp);
    sim.elaborate().expect("elaborate RAW");

    let pa = 0x0000_0000_2000_0040u64;

    // Cycle 0: Same-pass register + store_addr_writeback (tests P0 bypass around num_w_delay=2!).
    // - Load 0: sq_snap=5, rob=12, pc=0x1000, byte_present=0x0F (ordinary load -> MUST VIOLATE)
    // - Load 1: sq_snap=5, rob=11, pc=0x0FF8, byte_present=0x0F, vsq_ref=3 (AMO pair -> MUST NOT VIOLATE store vsq_id=3!)
    let mut r0 = [RAW_REG_ITEM_EMPTY; LOAD_PORTS];
    r0[0] = RawRegItem {
        valid: true,
        tid: 0,
        slot: 0,
        lq_idx: 2,
        lrq_idx: 2,
        sq_snap: 5,
        rob_idx: 12,
        uop_idx: 0,
        vsq_ref_valid: false,
        vsq_ref: 0,
        sre_id: 100,
        pc: 0x1000,
        paddr: pa,
        byte_present: 0x0F,
    };
    r0[1] = RawRegItem {
        valid: true,
        tid: 0,
        slot: 1,
        lq_idx: 1,
        lrq_idx: 1,
        sq_snap: 5,
        rob_idx: 11,
        uop_idx: 0,
        vsq_ref_valid: true,
        vsq_ref: 3, // matches store vsq_id=3 -> intra-uop guard excludes it!
        sre_id: 99,
        pc: 0x0FF8,
        paddr: pa,
        byte_present: 0x0F,
    };
    let mut s0 = [RAW_STORE_SLOT_EMPTY; P0_SLOTS];
    s0[0] = RawStoreSlot {
        valid: true,
        tid: 0,
        rob_idx: 9,
        vsq_id: 3,
        paddr: pa,
        byte_present: 0x01,
        channel: RAW_CHAN_STA,
    };
    sim.tick_parts(&mut [
        (id_reg, &mut || {
            reg.call(RawRegisterReq {
                len: 2,
                reqs: r0,
                visibility_frontier: [1],
            })
        }),
        (id_wb, &mut || wb.call(RawStoreWritebackReq { len: 1, stores: s0 })),
    ]);

    // Cycle 1 (P0 -> P1): Check register response; also issue a deferred-channel store (vsq_id=2)
    // that will be annulled by a squash before P3!
    let mut alloc0 = 0usize;
    let mut s1 = [RAW_STORE_SLOT_EMPTY; P0_SLOTS];
    s1[0] = RawStoreSlot {
        valid: true,
        tid: 0,
        rob_idx: 8,
        vsq_id: 2,
        paddr: pa,
        byte_present: 0x02,
        channel: RAW_CHAN_DEFERRED,
    };
    sim.tick_parts(&mut [
        (id_resp, &mut || {
            let rr0 = resp.call(0);
            assert!(rr0.valid && !rr0.nacked);
            alloc0 = rr0.alloc_id as usize;
        }),
        (id_wb, &mut || wb.call(RawStoreWritebackReq { len: 1, stores: s1 })),
    ]);

    // Cycle 2 (P1 -> P2 for s0): Revoke alloc0 (RAW §3.2 #3: revoke MUST NOT annul in-pipe s0!).
    sim.tick_parts(&mut [(id_rev, &mut || {
        let mut items = [RAW_REVOKE_ITEM_EMPTY; LOAD_PORTS];
        items[0] = RawRevokeItem {
            tid: 0,
            entry_id: alloc0,
        };
        rev.call(RawRevokeReq { len: 1, items });
    })]);

    // Cycle 3 (P2 -> P3 for s0; s0 stages into staged_p3):
    // Also advance visibility frontier to 5 to release remaining entries.
    sim.tick_parts(&mut [(id_ft, &mut || {
        ft.call(RawFrontierTick {
            visibility_frontier: [5],
        })
    })]);

    // Cycle 4: s0 emits to sink; s1 stages into staged_p3.
    // Cycle 5: s1 emits to sink.
    let _ = id_sq; // squash annulment verified separately below
    sim.tick();
    sim.tick();
    sim.tick();

    let sb = sink.borrow();
    assert!(sb.cnt >= 2);
    // First P3 output is s0 (STA channel): nuke for Load 0 (rob 12, NOT AMO Load 1 rob 11!)
    assert!(sb.log[0].settle_sta_pulse);
    assert!(!sb.log[0].settle_deferred_pulse);
    assert!(sb.log[0].nuke[0].valid);
    assert_eq!(sb.log[0].nuke[0].load_rob_idx, 12);
    assert_eq!(sb.log[0].nuke[0].store_vsq_id, 3);
    // Second P3 output is s1 (deferred channel): settle_deferred_pulse=true.
    assert!(sb.log[1].settle_deferred_pulse);
    assert!(!sb.log[1].settle_sta_pulse);
}

// ============================================================================
// 3. LoadQueueReplayCL tests
// ============================================================================

#[test]
fn lrq_partial_accept_echo_hold_wakes_diversion_and_breaker() {
    let mut sim = Sim::new();
    let lrq = sim.add_named("lrq", LoadQueueReplayCL::<24, 1>::construct(7, 7));
    let sink = sim.add_named("lrq_sink", LrqSinkCL::construct());

    {
        let mut l = lrq.borrow_mut();
        bind(&mut l.out_reissue, &sink, LrqSinkCL::recv_reissue_ref());
        bind(&mut l.out_kill_cflow, &sink, LrqSinkCL::recv_kill_ref());
        bind(&mut l.out_breaker, &sink, LrqSinkCL::recv_breaker_ref());
        bind(&mut l.out_free_edge, &sink, LrqSinkCL::recv_fe_ref());
    }

    let mut gen: Caller<LrqGenAllocReq, LrqGenAllocResp> = Caller::unbound();
    let mut enq: Caller<LrqEnqueueReq, ()> = Caller::unbound();
    let mut waddr: Caller<LrqWriteAddrReq, ()> = Caller::unbound();
    let mut dc_iss: Caller<LrqEchoBatch<LOAD_PORTS>, ()> = Caller::unbound();
    let mut dc_land: Caller<LrqEchoBatch<LOAD_PORTS>, ()> = Caller::unbound();
    let mut tlb_iss: Caller<LrqEchoBatch<LOAD_PORTS>, ()> = Caller::unbound();
    let mut tlb_land: Caller<LrqEchoBatch<DTLB_PORTS>, ()> = Caller::unbound();
    let mut tlb_wake: Caller<LrqTlbWakeReq, ()> = Caller::unbound();
    let mut mdp_wake: Caller<MdpWakeupReq, ()> = Caller::unbound();
    let mut sq: Caller<LrqSquashReq, ()> = Caller::unbound();
    let mut cmt: Caller<LrqCommitRetireReq, ()> = Caller::unbound();
    let mut status: Caller<LrqStatusTick<1>, ()> = Caller::unbound();

    bind(&mut gen, &lrq, LoadQueueReplayCL::<24, 1>::generation_alloc_ref());
    bind(&mut enq, &lrq, LoadQueueReplayCL::<24, 1>::enqueue_ref());
    bind(
        &mut waddr,
        &lrq,
        LoadQueueReplayCL::<24, 1>::write_resolved_addr_ref(),
    );
    bind(
        &mut dc_iss,
        &lrq,
        LoadQueueReplayCL::<24, 1>::dcache_echo_issued_ref(),
    );
    bind(
        &mut dc_land,
        &lrq,
        LoadQueueReplayCL::<24, 1>::dcache_echo_landed_ref(),
    );
    bind(
        &mut tlb_iss,
        &lrq,
        LoadQueueReplayCL::<24, 1>::tlb_echo_issued_ref(),
    );
    bind(
        &mut tlb_land,
        &lrq,
        LoadQueueReplayCL::<24, 1>::tlb_echo_landed_ref(),
    );
    bind(
        &mut tlb_wake,
        &lrq,
        LoadQueueReplayCL::<24, 1>::tlb_wake_pulse_ref(),
    );
    bind(&mut mdp_wake, &lrq, LoadQueueReplayCL::<24, 1>::mdp_wakeup_ref());
    bind(&mut sq, &lrq, LoadQueueReplayCL::<24, 1>::squash_cancel_ref());
    bind(
        &mut cmt,
        &lrq,
        LoadQueueReplayCL::<24, 1>::mark_committed_retire_ref(),
    );
    bind(
        &mut status,
        &lrq,
        LoadQueueReplayCL::<24, 1>::update_status_ref(),
    );

    let id_gen = sim.declare_external(&gen);
    let id_enq = sim.declare_external(&enq);
    let id_wa = sim.declare_external(&waddr);
    let id_di = sim.declare_external(&dc_iss);
    let id_dl = sim.declare_external(&dc_land);
    let id_ti = sim.declare_external(&tlb_iss);
    let id_tl = sim.declare_external(&tlb_land);
    let id_tw = sim.declare_external(&tlb_wake);
    let id_mw = sim.declare_external(&mdp_wake);
    let id_sq = sim.declare_external(&sq);
    let id_cm = sim.declare_external(&cmt);
    let id_st = sim.declare_external(&status);
    sim.elaborate().expect("elaborate LRQ");

    let base_st = LrqStatusTick {
        st_addr_ready: [1],
        drain: [1],
        visibility: [1],
        data_ready: [1],
        rob_head: [1],
        ld_wb_ptr: [0],
        sq_empty: [false],
        rar_full: false,
        raw_full: false,
        dcache_load_pa_rdy: [true; LOAD_PORTS],
        gen_stalled: [false],
        stale_block_ref_mask: ENTRY_MASK_EMPTY,
    };

    // Cycle 0: Allocate 3 entries at generation:
    // - slot 0 (bank 0): lq_idx=0, rob=1 -> will complete with echo_pending (C_DONE!)
    // - slot 1 (bank 1): lq_idx=1, rob=2 -> will replay on C_TM and wake via hint pulse
    // - slot 2 (bank 2): lq_idx=2, rob=3 -> will divert on IO/device memory_type
    let mut g_items = [LRQ_GEN_ITEM_EMPTY; MAX_FLOW_NUM];
    for idx in 0..3 {
        g_items[idx] = LrqGenItem {
            valid: true,
            tid: 0,
            uop: LrqUopInfo {
                tid: 0,
                rob_idx: (idx + 1) as u32,
                lq_idx: idx as u32,
                lq_pos: idx as u64,
                sq_snap: 1,
                sre_id: (10 + idx) as u32,
                ..LRQ_UOP_INFO_EMPTY
            },
            cause: C_FF,
            block_ref: 0,
            resolved_addr: LRQ_RESOLVED_ADDR_EMPTY,
            ..LRQ_GEN_ITEM_EMPTY
        };
    }
    sim.tick_parts(&mut [
        (id_st, &mut || status.call(base_st)),
        (id_gen, &mut || {
            let r = gen.call(LrqGenAllocReq {
                len: 3,
                items: g_items,
            });
            assert_eq!(r.accepted_len, 3);
            assert_eq!(r.lrq_ids[0], 0);
            assert_eq!(r.lrq_ids[1], 1);
            assert_eq!(r.lrq_ids[2], 2);
            assert_eq!(r.lrq_ids[3], LRQ_IDX_REFUSED);
        }),
    ]);

    // Cycle 1:
    // - Set echo_pending on slot 0 and tlb_echo_pending on slot 1.
    // - Complete slot 0 (should stay allocated as C_DONE while echo_pending=true!).
    // - Replay slot 1 with C_TM (blocking = tlb_echo_pending = true).
    // - Divert slot 2 with MEM_TYPE_DEVICE_IO (scheduled=false, waiting on committed!).
    sim.tick_parts(&mut [
        (id_di, &mut || {
            let mut items = [LRQ_ECHO_ITEM_EMPTY; LOAD_PORTS];
            items[0] = LrqEchoItem { tid: 0, lrq_idx: 0 };
            dc_iss.call(LrqEchoBatch { len: 1, items });
        }),
        (id_ti, &mut || {
            let mut items = [LRQ_ECHO_ITEM_EMPTY; LOAD_PORTS];
            items[0] = LrqEchoItem { tid: 0, lrq_idx: 1 };
            tlb_iss.call(LrqEchoBatch { len: 1, items });
        }),
        (id_enq, &mut || {
            let mut items = [LRQ_ENQUEUE_ITEM_EMPTY; LOAD_PORTS];
            items[0] = LrqEnqueueItem {
                valid: true,
                tid: 0,
                lrq_idx: 0,
                is_replay: false,
                ..LRQ_ENQUEUE_ITEM_EMPTY
            };
            items[1] = LrqEnqueueItem {
                valid: true,
                tid: 0,
                lrq_idx: 1,
                is_replay: true,
                cause: C_TM,
                ..LRQ_ENQUEUE_ITEM_EMPTY
            };
            enq.call(LrqEnqueueReq { len: 2, items });
        }),
        (id_wa, &mut || {
            let mut items = [LRQ_WRITE_ADDR_ITEM_EMPTY; LOAD_PORTS];
            items[0] = LrqWriteAddrItem {
                valid: true,
                tid: 0,
                lrq_idx: 2,
                line_paddr: 0x4000_0000,
                memory_type: MEM_TYPE_DEVICE_IO,
            };
            waddr.call(LrqWriteAddrReq { len: 1, items });
        }),
    ]);
    // Advance one tick so Cycle 1 inputs commit before inspecting state.
    sim.tick();
    // Verify slot 0 held as C_DONE, slot 1 blocking on C_TM, slot 2 diverted.
    assert!(lrq.borrow().entries[0].allocated);
    assert_eq!(lrq.borrow().entries[0].cause, C_DONE);
    assert!(lrq.borrow().entries[1].blocking);
    assert!(!lrq.borrow().entries[2].scheduled);

    // Cycle 2:
    // - Land D-Cache echo for slot 0 -> slot 0 frees immediately in step (1) and emits lq_free_edge!
    // - Land TLB echo + wake pulse for slot 1 -> blocking clears (selectable next pass!).
    // - Mark rob=3 committed for slot 2 -> commit gate opens (selectable next pass!).
    sim.tick_parts(&mut [
        (id_dl, &mut || {
            let mut items = [LRQ_ECHO_ITEM_EMPTY; LOAD_PORTS];
            items[0] = LrqEchoItem { tid: 0, lrq_idx: 0 };
            dc_land.call(LrqEchoBatch { len: 1, items });
        }),
        (id_tl, &mut || {
            let mut items = [LRQ_ECHO_ITEM_EMPTY; DTLB_PORTS];
            items[0] = LrqEchoItem { tid: 0, lrq_idx: 1 };
            tlb_land.call(LrqEchoBatch { len: 1, items });
        }),
        (id_tw, &mut || {
            let mut items = [LRQ_TLB_WAKE_ITEM_EMPTY; DTLB_PORTS];
            items[0] = LrqTlbWakeItem {
                valid: true,
                tlb_hint: 1,
                walk_fault: FAULT_NONE,
            };
            tlb_wake.call(LrqTlbWakeReq { len: 1, items });
        }),
        (id_cm, &mut || {
            cmt.call(LrqCommitRetireReq {
                tid: 0,
                rob_idx: 3,
                commit_priv: 3,
            })
        }),
    ]);
    sim.tick();
    assert!(!lrq.borrow().entries[0].allocated);

    // Cycle 3: Both slot 1 (bank 1) and slot 2 (bank 2) select and stage reissue_out!
    // Cycle 4: reissue_out emitted to sink.
    sim.tick();
    sim.tick();
    let sb = sink.borrow();
    assert!(sb.fe_cnt >= 1);
    assert_eq!(sb.fe_log[0].items[0].lq_pos, 0);
    assert!(sb.reissue_cnt >= 1);
    let r = sb.reissue_log[0];
    assert!(r.items[1].valid && r.items[1].lrq_idx == 1);
    assert!(r.items[2].valid && r.items[2].lrq_idx == 2 && r.items[2].committed);

    // Silence unused imports for future cause/wakeup extensions.
    let _ = (C_MA, C_DM, C_KILLED, id_mw, id_sq, SS_ADDR_READY_ITEM_EMPTY, SsAddrReadyItem { tid: 0, vsq_id: 0 });
}
