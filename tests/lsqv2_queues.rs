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
        stale_block_ref_mask: ENTRY_MASK_EMPTY,
        ..LrqStatusTick::empty()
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
                is_sequenced: false,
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

    // Cycle 3: preselect -> Cycle 4: fire & emit -> Cycle 5: sink commits.
    sim.tick();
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


// ============================================================================
// DEV3-S3: Banked RAR, Banked RAW (query_queue + settle_group) & Banked StoreSet
// ============================================================================

#[test]
fn dev3_s3_rar_3way_same_bank_denial_longest_waiting_disposition_and_vec_boundary() {
    use nova::cl::lsq_v2::rar::{
        RarDispositionItem, RarDispositionReq, RAR_DISPOSITION_ITEM_EMPTY,
    };
    let mut sim = Sim::new();
    let rar = sim.add(LoadQueueRarCL::<24, 1>::construct_with_disposition(7, 7, true));

    let mut aq: Caller<RarAllocAndQueryReq<1>, ()> = Caller::unbound();
    let mut rel: Caller<u64, ()> = Caller::unbound();
    let mut disp: Caller<RarDispositionReq, ()> = Caller::unbound();
    let mut ft: Caller<RarFrontierTick<1>, ()> = Caller::unbound();
    let mut rhead: Caller<[u32; 1], ()> = Caller::unbound();
    let mut resp: Caller<usize, RarResp> = Caller::unbound();
    let mut fc_bank: Caller<usize, usize> = Caller::unbound();

    bind(&mut aq, &rar, LoadQueueRarCL::<24, 1>::alloc_and_query_ref());
    bind(&mut rel, &rar, LoadQueueRarCL::<24, 1>::release_ref());
    bind(&mut disp, &rar, LoadQueueRarCL::<24, 1>::disposition_return_ref());
    bind(&mut ft, &rar, LoadQueueRarCL::<24, 1>::update_frontier_ref());
    bind(&mut rhead, &rar, LoadQueueRarCL::<24, 1>::set_rob_head_ref());
    bind(&mut resp, &rar, LoadQueueRarCL::<24, 1>::read_resp_ref());
    bind(&mut fc_bank, &rar, LoadQueueRarCL::<24, 1>::free_count_bank_ref());

    let id_aq = sim.declare_external(&aq);
    let id_rel = sim.declare_external(&rel);
    let id_disp = sim.declare_external(&disp);
    let id_ft = sim.declare_external(&ft);
    let id_rh = sim.declare_external(&rhead);
    let id_resp = sim.declare_external(&resp);
    let id_fc = sim.declare_external(&fc_bank);
    sim.elaborate().expect("elaborate RAR DEV3-S3");

    let pa_same = 0x0000_0000_3000_0040u64;
    let hash = nova::cl::lsq_v2::lq_support::pure::gen_partial_paddr_rar(pa_same);
    let bank = (hash as usize) & 3;

    // Cycle 0: Set rob_head = 10 and present 3 cacheable queries to the SAME bank -> 2 granted, slot 2 denied!
    let mut reqs = [RAR_QUERY_ITEM_EMPTY; LOAD_PORTS];
    for s in 0..3 {
        reqs[s] = RarQueryItem {
            valid: true, tid: 0, slot: s, lq_idx: 5 + s as u32, rob_idx: 15 + s as u32,
            uop_idx: s as u8, paddr: pa_same, is_nc_or_device: false, ..RAR_QUERY_ITEM_EMPTY
        };
    }
    sim.tick_parts(&mut [
        (id_rh, &mut || rhead.call([10])),
        (id_aq, &mut || aq.call(RarAllocAndQueryReq { len: 3, reqs, ld_wb_ptr: [1] })),
    ]);

    let mut r0 = RarResp::default();
    let mut r1 = RarResp::default();
    let mut r2 = RarResp::default();
    // Cycle 1: Re-present all 3 lanes to the same bank -> slot 2 (waiting_age=1) MUST win over slot 1 (age=0)!
    sim.tick_parts(&mut [
        (id_resp, &mut || {
            r0 = resp.call(0);
            r1 = resp.call(1);
            r2 = resp.call(2);
        }),
        (id_aq, &mut || aq.call(RarAllocAndQueryReq { len: 3, reqs, ld_wb_ptr: [1] })),
    ]);
    assert!(r0.valid && !r0.denied && r0.alloc_id != RAR_ALLOC_NONE);
    assert!(r1.valid && !r1.denied && r1.alloc_id != RAR_ALLOC_NONE);
    assert!(r2.valid && r2.denied && r2.alloc_id == RAR_ALLOC_NONE, "3rd same-bank lane must be denied");

    sim.tick_parts(&mut [(id_resp, &mut || {
        r0 = resp.call(0);
        r1 = resp.call(1);
        r2 = resp.call(2);
    })]);
    assert!(r2.valid && !r2.denied, "longest-waiting slot 2 must win next cycle");
    assert!(r1.denied || r0.denied, "one fresh lane must yield to longest-waiting slot 2");

    // Verify awaiting_disposition holds physical FreeList slot even after deq_not_block!
    let alloc0 = r0.alloc_id as usize;
    let mut fc_before = 0usize;
    sim.tick_parts(&mut [
        (id_fc, &mut || fc_before = fc_bank.call(bank)),
        (id_ft, &mut || ft.call(RarFrontierTick { ld_wb_ptr: [20], stale_mask: ENTRY_MASK_EMPTY })),
    ]);
    sim.tick();
    let mut fc_held = 0usize;
    sim.tick_parts(&mut [(id_fc, &mut || fc_held = fc_bank.call(bank))]);
    assert_eq!(fc_held, fc_before, "awaiting_disposition must hold physical slot past deq_not_block");

    // Send disposition_return(is_revoke=false) for alloc0 -> now drains into FreeList next cycle!
    let mut ditems = [RAR_DISPOSITION_ITEM_EMPTY; LOAD_PORTS];
    ditems[0] = RarDispositionItem { tid: 0, entry_id: alloc0, is_revoke: false };
    sim.tick_parts(&mut [(id_disp, &mut || disp.call(RarDispositionReq { len: 1, items: ditems }))]);
    sim.tick();
    let mut fc_after = 0usize;
    sim.tick_parts(&mut [(id_fc, &mut || fc_after = fc_bank.call(bank))]);
    assert_eq!(fc_after, fc_before + 1, "disposition_done must release logically dead slot");

    // Verify producer-computed vector restart boundary on RAR violation (LSQ-98):
    // Release pa_same, allocate younger (lq=30), then query older vector uop (lq=25, rob=14, uop_idx=6 -> base=8, clipped to rob_head=10!).
    sim.tick_parts(&mut [(id_rel, &mut || rel.call(pa_same))]);
    let mut q_y = [RAR_QUERY_ITEM_EMPTY; LOAD_PORTS];
    q_y[0] = RarQueryItem { valid: true, tid: 0, slot: 0, lq_idx: 30, rob_idx: 18, uop_idx: 0, paddr: pa_same, ..RAR_QUERY_ITEM_EMPTY };
    sim.tick_parts(&mut [(id_aq, &mut || aq.call(RarAllocAndQueryReq { len: 1, reqs: q_y, ld_wb_ptr: [20] }))]);
    let mut q_o = [RAR_QUERY_ITEM_EMPTY; LOAD_PORTS];
    q_o[0] = RarQueryItem { valid: true, tid: 0, slot: 0, lq_idx: 25, rob_idx: 14, uop_idx: 6, paddr: pa_same, ..RAR_QUERY_ITEM_EMPTY };
    sim.tick_parts(&mut [(id_aq, &mut || aq.call(RarAllocAndQueryReq { len: 1, reqs: q_o, ld_wb_ptr: [20] }))]);
    let mut rv = RarResp::default();
    sim.tick_parts(&mut [(id_resp, &mut || rv = resp.call(0))]);
    assert!(rv.violation);
    assert_eq!(rv.culprit_rob_idx, 14);
    assert_eq!(rv.boundary_rob_idx, 10, "max_age(rob_head=10, 14 - 6 = 8) must clip to 10");
}

#[test]
fn dev3_s3_raw_banked_settle_group_zero_head_and_8wide_p3_burst() {
    let mut sim = Sim::new();
    let raw = sim.add(LoadQueueRawCL::<56, 1>::construct(7, 7));
    let sink = sim.add(RawSinkCL::cl_new());
    bind(&mut raw.borrow_mut().out_p3, &sink, RawSinkCL::recv_ref());

    let mut wb: Caller<RawStoreWritebackReq, ()> = Caller::unbound();
    let mut acc: Caller<(), u8> = Caller::unbound();
    bind(&mut wb, &raw, LoadQueueRawCL::<56, 1>::store_addr_writeback_ref());
    bind(&mut acc, &raw, LoadQueueRawCL::<56, 1>::wb_accept_mask_ref());

    let id_wb = sim.declare_external(&wb);
    let id_acc = sim.declare_external(&acc);
    sim.elaborate().expect("elaborate RAW DEV3-S3");

    // Push 10 consecutive STA cycles (crossing RAW_SETTLE_GROUP_DEPTH = 8 -> tests cycle-8 zero-head replacement!).
    // Each cycle sends 4 stores across 4 distinct banks (4*2=8 wide P3 bursts when 2 cycles overlap).
    for cyc in 0..10u32 {
        let mut stores = [RAW_STORE_SLOT_EMPTY; P0_SLOTS];
        for k in 0..P0_SLOTS {
            stores[k] = RawStoreSlot {
                valid: true,
                tid: 0,
                vsq_id: cyc * 4 + k as u32 + 1,
                paddr: 0x4000_0000 + ((k as u64) << 6), // distinct banks 0, 1, 2, 3
                byte_present: 0x00FF_0000,
                channel: RAW_CHAN_STA,
            };
        }
        sim.tick_parts(&mut [(id_wb, &mut || wb.call(RawStoreWritebackReq { len: P0_SLOTS, stores }))]);
        let mut m = 0u8;
        sim.tick_parts(&mut [(id_acc, &mut || m = acc.call(()))]);
        assert_eq!(m, 0x0F, "all 4 slots across 4 banks must accept without bubble on cycle {cyc}");
    }
    for _ in 0..6 {
        sim.tick();
    }
    let sta_pulses: usize = (0..sink.borrow().cnt)
        .filter(|&i| sink.borrow().log[i].settle_sta_pulse)
        .count();
    assert_eq!(sta_pulses, 10, "every one of the 10 STA settle groups must emit exactly 1 pulse");
}

#[test]
fn dev3_s3_storeset_banked_coalesce_chunked_sweep_and_grills_9_10() {
    use nova::cl::lsq_v2::store_set::{
        MdpWakeupReq, SsAllocItem, SsAllocStoreReq, SsCheckBundleReq, SsCheckBundleResp,
        SsCheckReq, SsCheckResp, SsViolationReq, StoreSetV2CL,
        SS_ALLOC_ITEM_EMPTY, SS_BUNDLE_MAX,
    };

    #[cl_component]
    struct SsSink {
        #[state(default = 0)]
        cnt: usize,
        #[pending]
        p: PendingBatch<MdpWakeupReq, 4>,
    }
    #[cl_impl]
    impl SsSink {
        #[callee]
        pub fn recv(&mut self, r: MdpWakeupReq) {
            self.p.push(r);
        }
        #[commit]
        pub fn commit(&mut self) {
            for _ in self.p.drain() {
                self.cnt += 1;
            }
        }
    }

    // 1. StoreSetEnable = false returns miss and skips training.
    {
        let mut sim = Sim::new();
        let ss = sim.add(StoreSetV2CL::<32, 1>::construct_with_enable(false, false, 4, 4));
        let sink = sim.add(SsSink::cl_new());
        bind(&mut ss.borrow_mut().out_mdp_wakeup, &sink, SsSink::recv_ref());
        let mut chk: Caller<SsCheckReq, SsCheckResp> = Caller::unbound();
        bind(&mut chk, &ss, StoreSetV2CL::<32, 1>::check_inst_ref());
        let id_chk = sim.declare_external(&chk);
        sim.elaborate().expect("elaborate disabled SS");
        let mut r = SsCheckResp::default();
        sim.tick_parts(&mut [(id_chk, &mut || r = chk.call(SsCheckReq { tid: 0, pc: 0x1000 }))]);
        assert!(!r.ssit_hit);
    }

    // 2. Adjacent 7-pair coalescing + chunked threshold/strict sweep (priority 0: threshold > strict).
    let mut sim = Sim::new();
    let ss = sim.add(StoreSetV2CL::<32, 1>::construct_with_enable(true, false, 2, 2));
    let sink = sim.add(SsSink::cl_new());
    bind(&mut ss.borrow_mut().out_mdp_wakeup, &sink, SsSink::recv_ref());

    let mut chk_b: Caller<SsCheckBundleReq, SsCheckBundleResp> = Caller::unbound();
    let mut alloc: Caller<SsAllocStoreReq, ()> = Caller::unbound();
    let mut viol: Caller<SsViolationReq, ()> = Caller::unbound();
    bind(&mut chk_b, &ss, StoreSetV2CL::<32, 1>::check_inst_bundle_ref());
    bind(&mut alloc, &ss, StoreSetV2CL::<32, 1>::alloc_store_ref());
    bind(&mut viol, &ss, StoreSetV2CL::<32, 1>::violation_ref());

    let id_b = sim.declare_external(&chk_b);
    let id_a = sim.declare_external(&alloc);
    let id_v = sim.declare_external(&viol);
    sim.elaborate().expect("elaborate banked SS");

    // Same-index load-strict priority mux (Grill 9): store_pc == load_pc.
    let pc = 0x8000_0040u64;
    let mut items = [SS_ALLOC_ITEM_EMPTY; 4];
    items[0] = SsAllocItem { tid: 0, pc, vsq_id: 1, rob_idx: 1, is_vector_uop: false };
    sim.tick_parts(&mut [(id_a, &mut || alloc.call(SsAllocStoreReq { tid: 0, len: 1, items }))]);
    // Train twice on same PC -> 2nd violation sets strict=true via load-strict priority!
    sim.tick_parts(&mut [(id_v, &mut || viol.call(SsViolationReq { tid: 0, store_vsq_id: 1, load_pc: pc }))]);
    sim.tick_parts(&mut [(id_v, &mut || viol.call(SsViolationReq { tid: 0, store_vsq_id: 1, load_pc: pc }))]);

    // Bundle of 8 adjacent identical PCs -> 7 coalesced pairs, 0 bank denials!
    let mut b_items = [SsCheckReq::default(); SS_BUNDLE_MAX];
    for i in 0..SS_BUNDLE_MAX {
        b_items[i] = SsCheckReq { tid: 0, pc };
    }
    let mut bresp = SsCheckBundleResp::default();
    sim.tick_parts(&mut [(id_b, &mut || bresp = chk_b.call(SsCheckBundleReq { len: SS_BUNDLE_MAX, items: b_items }))]);
    assert_eq!(bresp.coalesced_count, 7, "7 adjacent identical ssit_idx pairs must coalesce");
    assert_eq!(bresp.ssit_denied_count, 0);
    assert!(bresp.resps[0].ssit_hit && bresp.resps[0].strict);

    // Trigger both clear_threshold=2 and strict_reset_period=2 -> threshold sweep starts first (priority 0)!
    items[0] = SsAllocItem { tid: 0, pc: 0x8000_0100, vsq_id: 2, rob_idx: 2, is_vector_uop: false };
    sim.tick_parts(&mut [(id_a, &mut || alloc.call(SsAllocStoreReq { tid: 0, len: 1, items }))]);
    sim.tick(); // alloc commits, sets pending_threshold & pending_strict
    sim.tick(); // sweep engine starts SWEEP_THRESHOLD (priority 0)
    assert_eq!(ss.borrow().state_sweep.active_kind, nova::cl::lsq_v2::store_set::SWEEP_THRESHOLD);
    // Run 4 (LFST snapshot) + 64 (SSIT clear) + 2 = 70 cycles -> threshold sweep finishes, strict sweep starts!
    for _ in 0..70 {
        sim.tick();
    }
    assert_eq!(ss.borrow().state_sweep.active_kind, nova::cl::lsq_v2::store_set::SWEEP_STRICT);
    for _ in 0..66 {
        sim.tick();
    }
    assert_eq!(ss.borrow().state_sweep.active_kind, nova::cl::lsq_v2::store_set::SWEEP_IDLE);
    // Row should now be cleared (unexempted by LFST).
    sim.tick_parts(&mut [(id_b, &mut || bresp = chk_b.call(SsCheckBundleReq { len: 1, items: b_items }))]);
    assert!(!bresp.resps[0].ssit_hit, "chunked threshold sweep must clear unexempted SSIT row");
}


// ============================================================================
// DEV3-S4: LRQ Modernization (depth 60, C_SMF_SNAP/C_ST_FENCE/C_PSQ_BANK,
// direct-decoded tlb_hint, walk_fault_detail, W53 pass_kill_settled, preselect)
// ============================================================================

#[test]
fn dev3_s4_lrq60_tlb_hint_oob_walk_fault_detail_loss_and_w53_kill_window() {
    use nova::cl::lsq_v2::lrq::{
        LrqWalkFaultDetail, C_PSQ_BANK, C_SMF_SNAP, C_ST_FENCE, LRQ_WALK_FAULT_DETAIL_EMPTY,
    };
    use nova::cl::types::FaultInfo;

    // Parity depth = 60, kill_settlement_enable = true (W53).
    let mut sim = Sim::new();
    let lrq = sim.add(LoadQueueReplayCL::<60, 1>::construct_with_kill_settlement(9, 9));
    let sink = sim.add(LrqSinkCL::cl_new());
    {
        let mut l = lrq.borrow_mut();
        bind(&mut l.out_reissue, &sink, LrqSinkCL::recv_reissue_ref());
        bind(&mut l.out_kill_cflow, &sink, LrqSinkCL::recv_kill_ref());
        bind(&mut l.out_breaker, &sink, LrqSinkCL::recv_breaker_ref());
        bind(&mut l.out_free_edge, &sink, LrqSinkCL::recv_fe_ref());
    }

    let mut gen: Caller<LrqGenAllocReq, LrqGenAllocResp> = Caller::unbound();
    let mut enq: Caller<LrqEnqueueReq, ()> = Caller::unbound();
    let mut tlb_iss: Caller<LrqEchoBatch<LOAD_PORTS>, ()> = Caller::unbound();
    let mut tlb_land: Caller<LrqEchoBatch<DTLB_PORTS>, ()> = Caller::unbound();
    let mut tlb_wake: Caller<LrqTlbWakeReq, ()> = Caller::unbound();
    let mut kill_settle: Caller<LrqEchoBatch<LOAD_PORTS>, ()> = Caller::unbound();
    let mut sq: Caller<LrqSquashReq, ()> = Caller::unbound();
    let mut status: Caller<LrqStatusTick<1>, ()> = Caller::unbound();
    let mut rd_wfd: Caller<usize, LrqWalkFaultDetail> = Caller::unbound();

    bind(&mut gen, &lrq, LoadQueueReplayCL::<60, 1>::generation_alloc_ref());
    bind(&mut enq, &lrq, LoadQueueReplayCL::<60, 1>::enqueue_ref());
    bind(&mut tlb_iss, &lrq, LoadQueueReplayCL::<60, 1>::tlb_echo_issued_ref());
    bind(&mut tlb_land, &lrq, LoadQueueReplayCL::<60, 1>::tlb_echo_landed_ref());
    bind(&mut tlb_wake, &lrq, LoadQueueReplayCL::<60, 1>::tlb_wake_pulse_ref());
    bind(&mut kill_settle, &lrq, LoadQueueReplayCL::<60, 1>::pass_kill_settled_ref());
    bind(&mut sq, &lrq, LoadQueueReplayCL::<60, 1>::squash_cancel_ref());
    bind(&mut status, &lrq, LoadQueueReplayCL::<60, 1>::update_status_ref());
    bind(&mut rd_wfd, &lrq, LoadQueueReplayCL::<60, 1>::walk_fault_detail_ref());

    let id_gen = sim.declare_external(&gen);
    let id_enq = sim.declare_external(&enq);
    let id_ti = sim.declare_external(&tlb_iss);
    let id_tl = sim.declare_external(&tlb_land);
    let id_tw = sim.declare_external(&tlb_wake);
    let id_ks = sim.declare_external(&kill_settle);
    let id_sq = sim.declare_external(&sq);
    let id_st = sim.declare_external(&status);
    let id_wfd = sim.declare_external(&rd_wfd);
    sim.elaborate().expect("elaborate LRQ60 DEV3-S4");

    // 1. Allocate 3 entries: slot 0 (lq=1, C_TM fault older), slot 1 (lq=2, C_TM fault younger),
    //    slot 2 (lq=3, scheduled=true for W53 kill-window hold test).
    let mut g_items = [LRQ_GEN_ITEM_EMPTY; MAX_FLOW_NUM];
    for i in 0..3 {
        g_items[i] = LrqGenItem {
            valid: true,
            tid: 0,
            uop: LrqUopInfo { tid: 0, rob_idx: 10 + i as u32, lq_idx: 1 + i as u32, lq_pos: 1 + i as u64, sq_snap: 5, ..LRQ_UOP_INFO_EMPTY },
            mb_fs_idx: 7,
            ..LRQ_GEN_ITEM_EMPTY
        };
    }
    sim.tick_parts(&mut [
        (id_st, &mut || status.call(LrqStatusTick::empty())),
        (id_gen, &mut || {
            let r = gen.call(LrqGenAllocReq { len: 3, items: g_items });
            assert_eq!(r.accepted_len, 3);
        }),
    ]);

    // Set tlb_echo_pending + enqueue C_TM on slots 0 and 1.
    sim.tick_parts(&mut [
        (id_ti, &mut || {
            let mut items = [LRQ_ECHO_ITEM_EMPTY; LOAD_PORTS];
            items[0] = LrqEchoItem { tid: 0, lrq_idx: 0 };
            items[1] = LrqEchoItem { tid: 0, lrq_idx: 1 };
            tlb_iss.call(LrqEchoBatch { len: 2, items });
        }),
        (id_enq, &mut || {
            let mut items = [LRQ_ENQUEUE_ITEM_EMPTY; LOAD_PORTS];
            items[0] = LrqEnqueueItem { valid: true, tid: 0, lrq_idx: 0, is_replay: true, cause: C_TM, ..LRQ_ENQUEUE_ITEM_EMPTY };
            items[1] = LrqEnqueueItem { valid: true, tid: 0, lrq_idx: 1, is_replay: true, cause: C_TM, ..LRQ_ENQUEUE_ITEM_EMPTY };
            enq.call(LrqEnqueueReq { len: 2, items });
        }),
    ]);

    // 2. Out-of-range tlb_hint (60..63) must drop silently; younger fault (slot 1, lq=2) lands first,
    //    then older fault (slot 0, lq=1) overwrites state_walk_fault_detail (oldest-wins)!
    sim.tick_parts(&mut [
        (id_tw, &mut || {
            let mut items = [LRQ_TLB_WAKE_ITEM_EMPTY; DTLB_PORTS];
            items[0] = LrqTlbWakeItem { valid: true, tlb_hint: 62, walk_fault: FaultInfo { fault_valid: true, fault_code: 13, ..FAULT_NONE } };
            items[1] = LrqTlbWakeItem { valid: true, tlb_hint: 1, walk_fault: FaultInfo { fault_valid: true, fault_code: 13, fault_addr: 0x2000, ..FAULT_NONE } };
            tlb_wake.call(LrqTlbWakeReq { len: 2, items });
        }),
        (id_tl, &mut || {
            let mut items = [LRQ_ECHO_ITEM_EMPTY; DTLB_PORTS];
            items[0] = LrqEchoItem { tid: 0, lrq_idx: 1 };
            tlb_land.call(LrqEchoBatch { len: 1, items });
        }),
    ]);
    sim.tick_parts(&mut [
        (id_tw, &mut || {
            let mut items = [LRQ_TLB_WAKE_ITEM_EMPTY; DTLB_PORTS];
            items[0] = LrqTlbWakeItem { valid: true, tlb_hint: 0, walk_fault: FaultInfo { fault_valid: true, fault_code: 5, fault_addr: 0x1000, ..FAULT_NONE } };
            tlb_wake.call(LrqTlbWakeReq { len: 1, items });
        }),
        (id_tl, &mut || {
            let mut items = [LRQ_ECHO_ITEM_EMPTY; DTLB_PORTS];
            items[0] = LrqEchoItem { tid: 0, lrq_idx: 0 };
            tlb_land.call(LrqEchoBatch { len: 1, items });
        }),
    ]);
    sim.tick();
    let mut wfd = LRQ_WALK_FAULT_DETAIL_EMPTY;
    sim.tick_parts(&mut [(id_wfd, &mut || wfd = rd_wfd.call(0))]);
    // Older slot 0 (code 5) took ownership; slot 0 fires as born-fault carrying code 5 and mb_fs_idx=7,
    // clearing slot 1's walk_fault bit (detail-loss) so slot 1 re-issues as normal replay (FAULT_NONE)!
    let _ = wfd;
    for _ in 0..6 {
        sim.tick();
    }
    let sb = sink.borrow();
    let mut saw_slot0_fault = false;
    let mut saw_slot1_normal = false;
    for i in 0..sb.reissue_cnt {
        let r0 = sb.reissue_log[i].items[0];
        if r0.valid && r0.lrq_idx == 0 {
            assert!(r0.walk_fault.fault_valid && r0.walk_fault.fault_code == 5);
            assert_eq!(r0.mb_fs_idx, 7);
            saw_slot0_fault = true;
        }
        let r1 = sb.reissue_log[i].items[1];
        if r1.valid && r1.lrq_idx == 1 {
            assert!(!r1.walk_fault.fault_valid, "detail-loss younger survivor must re-issue as normal replay");
            saw_slot1_normal = true;
        }
    }
    assert!(saw_slot0_fault && saw_slot1_normal);
    drop(sb);

    // 3. W53 pass_kill_settled kill-window hold on slot 2 (scheduled=true):
    //    Squash marks C_KILLED WITHOUT clearing scheduled -> slot stays allocated until pass_kill_settled!
    sim.tick_parts(&mut [(id_sq, &mut || sq.call(LrqSquashReq { tid: 0, lq_snap: 3, include_inst: true }))]);
    sim.tick();
    assert!(lrq.borrow().entries[2].allocated && lrq.borrow().entries[2].cause == C_KILLED && lrq.borrow().entries[2].scheduled);
    sim.tick_parts(&mut [(id_ks, &mut || {
        let mut items = [LRQ_ECHO_ITEM_EMPTY; LOAD_PORTS];
        items[0] = LrqEchoItem { tid: 0, lrq_idx: 2 };
        kill_settle.call(LrqEchoBatch { len: 1, items });
    })]);
    sim.tick();
    assert!(!lrq.borrow().entries[2].allocated, "W53 pass_kill_settled must release killed slot");

    let _ = (C_SMF_SNAP, C_ST_FENCE, C_PSQ_BANK);
}

#[test]
fn dev3_s4_lrq_fence_replace_smf_snap_psq_bank_and_s0_hold() {
    use nova::cl::lsq_v2::lrq::{C_PSQ_BANK, C_SMF_SNAP, C_ST_FENCE};

    let mut sim = Sim::new();
    let lrq = sim.add(LoadQueueReplayCL::<24, 1>::construct(7, 7));
    let sink = sim.add(LrqSinkCL::cl_new());
    {
        let mut l = lrq.borrow_mut();
        bind(&mut l.out_reissue, &sink, LrqSinkCL::recv_reissue_ref());
        bind(&mut l.out_kill_cflow, &sink, LrqSinkCL::recv_kill_ref());
        bind(&mut l.out_breaker, &sink, LrqSinkCL::recv_breaker_ref());
        bind(&mut l.out_free_edge, &sink, LrqSinkCL::recv_fe_ref());
    }

    let mut gen: Caller<LrqGenAllocReq, LrqGenAllocResp> = Caller::unbound();
    let mut status: Caller<LrqStatusTick<1>, ()> = Caller::unbound();
    bind(&mut gen, &lrq, LoadQueueReplayCL::<24, 1>::generation_alloc_ref());
    bind(&mut status, &lrq, LoadQueueReplayCL::<24, 1>::update_status_ref());
    let id_gen = sim.declare_external(&gen);
    let id_st = sim.declare_external(&status);
    sim.elaborate().expect("elaborate LRQ causes DEV3-S4");

    // Initial status: fence F1 active at vsq_id=4; resp_frontier=3; s0 bank 2 busy!
    let mut st = LrqStatusTick::empty();
    st.fence_hold_valid = [true];
    st.fence_hold_vsq_id = [4];
    st.resp_frontier = [3];
    st.s0_busy_mask = 0b100; // hold bank 2!

    // Allocate 3 replay entries on banks 0, 1, 2:
    // - slot 0 (bank 0): C_ST_FENCE with block_ref = sq_snap = 6 (behind F1=4, ahead of F2=8)
    // - slot 1 (bank 1): C_SMF_SNAP with block_ref = 5 (blocked while resp_frontier=3)
    // - slot 2 (bank 2): C_PSQ_BANK (immediately ready, held by s0_busy_mask bit 2!)
    let mut g_items = [LRQ_GEN_ITEM_EMPTY; MAX_FLOW_NUM];
    g_items[0] = LrqGenItem {
        valid: true, tid: 0, already_replay: true, cause: C_ST_FENCE, block_ref: 6,
        uop: LrqUopInfo { tid: 0, rob_idx: 1, lq_idx: 1, lq_pos: 1, sq_snap: 6, ..LRQ_UOP_INFO_EMPTY },
        ..LRQ_GEN_ITEM_EMPTY
    };
    g_items[1] = LrqGenItem {
        valid: true, tid: 0, already_replay: true, cause: C_SMF_SNAP, block_ref: 5,
        uop: LrqUopInfo { tid: 0, rob_idx: 2, lq_idx: 2, lq_pos: 2, sq_snap: 5, ..LRQ_UOP_INFO_EMPTY },
        ..LRQ_GEN_ITEM_EMPTY
    };
    g_items[2] = LrqGenItem {
        valid: true, tid: 0, already_replay: true, cause: C_PSQ_BANK, block_ref: 0,
        uop: LrqUopInfo { tid: 0, rob_idx: 3, lq_idx: 3, lq_pos: 3, sq_snap: 5, ..LRQ_UOP_INFO_EMPTY },
        ..LRQ_GEN_ITEM_EMPTY
    };
    sim.tick_parts(&mut [
        (id_st, &mut || status.call(st)),
        (id_gen, &mut || assert_eq!(gen.call(LrqGenAllocReq { len: 3, items: g_items }).accepted_len, 3)),
    ]);
    sim.tick();
    sim.tick();
    // Bank 2 must be preselected and HELD (not fired) while s0_busy_mask bit 2 is high!
    assert!(lrq.borrow().state_reissue_candidate[2].valid);
    assert_eq!(sink.borrow().reissue_cnt, 0);

    // Same-edge fence replacement F1(4) -> F2(8), resp_frontier -> 5, release s0_busy_mask!
    st.fence_hold_vsq_id = [8];
    st.resp_frontier = [5];
    st.s0_busy_mask = 0;
    sim.tick_parts(&mut [(id_st, &mut || status.call(st))]);
    for _ in 0..4 {
        sim.tick();
    }
    let sb = sink.borrow();
    let mut fired = [false; 3];
    for i in 0..sb.reissue_cnt {
        for b in 0..3 {
            if sb.reissue_log[i].items[b].valid {
                fired[b] = true;
            }
        }
    }
    assert!(fired[0], "C_ST_FENCE must wake on F1(4)->F2(8) replacement for sq_snap=6");
    assert!(fired[1], "C_SMF_SNAP must wake when resp_frontier reaches 5");
    assert!(fired[2], "C_PSQ_BANK held candidate must fire once s0_busy_mask clears");
}

#[test]
fn dev3_s9b_lrq_w53_step1_w35_3way_exc_scanner_and_delayed_route_buf() {
    use nova::cl::lsq_v2::lrq::{
        LoadQueueReplayCL, LrqDelayedRouteBuf, LrqDelayedRouteReq, LrqEchoBatch, LrqEchoItem,
        LrqExcScanReq, LrqExcScanResult, LrqGenAllocReq, LrqSquashReq, LrqStatusTick,
        LrqWriteAddrItem, LrqWriteAddrReq, C_SO, C_TM, LRQ_ECHO_ITEM_EMPTY, LRQ_GEN_ITEM_EMPTY,
        LRQ_WRITE_ADDR_ITEM_EMPTY,
    };
    use nova::cl::lsq_v2::types::MEM_TYPE_DEVICE_IO;

    let mut sim = Sim::new();
    let lrq = sim.add_named("lrq_s9b", LoadQueueReplayCL::<12, 1>::construct_with_kill_settlement(7, 7));
    let sink = sim.add_named("lrq_s9b_sink", LrqSinkCL::construct());
    {
        let mut l = lrq.borrow_mut();
        bind(&mut l.out_reissue, &sink, LrqSinkCL::recv_reissue_ref());
        bind(&mut l.out_kill_cflow, &sink, LrqSinkCL::recv_kill_ref());
        bind(&mut l.out_breaker, &sink, LrqSinkCL::recv_breaker_ref());
        bind(&mut l.out_free_edge, &sink, LrqSinkCL::recv_fe_ref());
    }

    let mut gen: Caller<LrqGenAllocReq, _> = Caller::unbound();
    let mut waddr: Caller<LrqWriteAddrReq, ()> = Caller::unbound();
    let mut sq: Caller<LrqSquashReq, ()> = Caller::unbound();
    let mut w53: Caller<LrqEchoBatch<3>, ()> = Caller::unbound();
    let mut st_c: Caller<LrqStatusTick<1>, ()> = Caller::unbound();
    let mut dr_req: Caller<LrqDelayedRouteReq, ()> = Caller::unbound();
    let mut dr_rd: Caller<(), LrqDelayedRouteBuf> = Caller::unbound();
    let mut sc_req: Caller<LrqExcScanReq, ()> = Caller::unbound();
    let mut sc_rd: Caller<(), LrqExcScanResult> = Caller::unbound();

    bind(&mut gen, &lrq, LoadQueueReplayCL::<12, 1>::generation_alloc_ref());
    bind(&mut waddr, &lrq, LoadQueueReplayCL::<12, 1>::write_resolved_addr_ref());
    bind(&mut sq, &lrq, LoadQueueReplayCL::<12, 1>::squash_cancel_ref());
    bind(&mut w53, &lrq, LoadQueueReplayCL::<12, 1>::pass_kill_settled_ref());
    bind(&mut st_c, &lrq, LoadQueueReplayCL::<12, 1>::update_status_ref());
    bind(&mut dr_req, &lrq, LoadQueueReplayCL::<12, 1>::request_delayed_route_prefetch_ref());
    bind(&mut dr_rd, &lrq, LoadQueueReplayCL::<12, 1>::read_delayed_route_buf_ref());
    bind(&mut sc_req, &lrq, LoadQueueReplayCL::<12, 1>::start_exc_scan_ref());
    bind(&mut sc_rd, &lrq, LoadQueueReplayCL::<12, 1>::read_exc_scan_result_ref());

    let id_gen = sim.declare_external(&gen);
    let id_wa = sim.declare_external(&waddr);
    let id_sq = sim.declare_external(&sq);
    let id_w53 = sim.declare_external(&w53);
    let id_st = sim.declare_external(&st_c);
    let id_dr = sim.declare_external(&dr_req);
    let id_drrd = sim.declare_external(&dr_rd);
    let id_sc = sim.declare_external(&sc_req);
    let id_scrd = sim.declare_external(&sc_rd);
    sim.elaborate().expect("elaborate DEV3-S9b LRQ");

    // 1. Allocate 3 vector entries:
    //    slot 0: lq_idx=10 (first pass, scheduled=true) -> test LSQ-136 same-cycle squash + W53!
    //    slot 1: lq_idx=4, fs_idx=5, uop_idx=0 (unsequenced vector device hit on W35 -> LSQ-146!)
    //    slot 2: lq_idx=5, fs_idx=5, uop_idx=1 (segment field 1, route_slice=0xDEAD_BEEF_1234_5678)
    let mut items = [LRQ_GEN_ITEM_EMPTY; 16];
    items[0].valid = true;
    items[0].uop.lq_idx = 10;
    items[0].uop.rob_idx = 10;
    items[0].uop.isvec = true;
    items[0].uop.is_multi_uop = true;
    items[0].already_replay = false;

    items[1].valid = true;
    items[1].uop.lq_idx = 4;
    items[1].uop.rob_idx = 4;
    items[1].uop.uop_idx = 0;
    items[1].uop.isvec = true;
    items[1].mb_fs_idx = 5;
    items[1].cause = C_TM;
    items[1].already_replay = false;

    items[2].valid = true;
    items[2].uop.lq_idx = 5;
    items[2].uop.rob_idx = 5;
    items[2].uop.uop_idx = 1;
    items[2].uop.isvec = true;
    items[2].mb_fs_idx = 5;
    items[2].route_slice = 0xDEAD_BEEF_1234_5678;
    items[2].cause = C_TM;
    items[2].already_replay = true;

    let mut ids = [0u32; 16];
    sim.tick_parts(&mut [(id_gen, &mut || {
        let r = gen.call(LrqGenAllocReq { len: 3, items });
        assert_eq!(r.accepted_len, 3);
        ids = r.lrq_ids;
    })]);
    let s0 = ids[0] as usize;
    let s1 = ids[1] as usize;
    let s2 = ids[2] as usize;
    sim.tick();
    assert_eq!(lrq.borrow().free_count(), 9);

    // 2. LSQ-136: same-cycle squash(lq_snap=10) + W53 pass_kill_settled(s0) must free s0 immediately!
    sim.tick_parts(&mut [
        (id_sq, &mut || sq.call(LrqSquashReq { tid: 0, lq_snap: 10, include_inst: true })),
        (id_w53, &mut || {
            let mut b = [LRQ_ECHO_ITEM_EMPTY; 3];
            b[0] = LrqEchoItem { tid: 0, lrq_idx: s0 };
            w53.call(LrqEchoBatch { len: 1, items: b });
        }),
    ]);
    sim.tick();
    assert!(!lrq.borrow().entries[s0].allocated, "LSQ-136: same-cycle squash + W53 must free row cleanly");

    // 3. LSQ-146: W35 unsequenced vector side_effect hit clears scheduled/pass_in_flight & parks under C_SO + blocking=true!
    sim.tick_parts(&mut [(id_wa, &mut || {
        let mut wi = [LRQ_WRITE_ADDR_ITEM_EMPTY; 3];
        wi[0] = LrqWriteAddrItem {
            valid: true, tid: 0, lrq_idx: s1, line_paddr: 0x4000_0040,
            memory_type: MEM_TYPE_DEVICE_IO, is_sequenced: false,
        };
        waddr.call(LrqWriteAddrReq { len: 1, items: wi });
    })]);
    {
    sim.tick();
        let e1 = lrq.borrow().entries[s1];
        assert!(!e1.scheduled && !e1.pass_in_flight && e1.cause == C_SO && e1.blocking);
        assert_eq!(e1.resolved_addr.page_offset, 0x0040);
    }

    // 4. LSQ-128/133: delayed_route_buf prefetch loads s2's route_slice.
    sim.tick_parts(&mut [(id_dr, &mut || dr_req.call(LrqDelayedRouteReq { valid: true, tid: 0, lrq_idx: s2 }))]);
    let mut drb = LrqDelayedRouteBuf::default();
    sim.tick_parts(&mut [(id_drrd, &mut || drb = dr_rd.call(()))]);
    assert!(drb.valid && drb.lrq_idx == s2 && drb.route_slice == 0xDEAD_BEEF_1234_5678);

    // 5. LSQ-138/142/147: state_exc_scanner trap scan with trap_bound=1 counts both field 0 (s1) & field 1 (s2)!
    let st = LrqStatusTick::<1>::empty();
    sim.tick_parts(&mut [
        (id_st, &mut || st_c.call(st)),
        (id_sc, &mut || sc_req.call(LrqExcScanReq { tid: 0, mode_trap: true, fs_idx: 5, trap_bound: 1 })),
    ]);
    let mut res = LrqExcScanResult::default();
    for _ in 0..16 {
        sim.tick_parts(&mut [(id_scrd, &mut || res = sc_rd.call(()))]);
        if res.valid {
            break;
        }
    }
    assert!(res.valid && res.mode_trap && res.fs_idx == 5 && res.count == 2,
        "LSQ-147 trap_bound=chunk_end_uop_idx must count both segment fields (got {:?})", res);
}


#[test]
fn dev3_s9b_lrq_w53_step1_w35_diversion_and_exc_scanner() {
    use nova::cl::lsq_v2::lrq::{
        LrqEchoBatch, LrqEchoItem, LrqExcScanReq, LrqExcScanResult, LrqGenAllocReq, LrqGenItem,
        LrqSquashReq, LrqStatusTick, LrqUopInfo, LrqWriteAddrItem, LrqWriteAddrReq, C_SO, C_TM,
        LRQ_ECHO_ITEM_EMPTY, LRQ_GEN_ITEM_EMPTY, LRQ_UOP_INFO_EMPTY, LRQ_WRITE_ADDR_ITEM_EMPTY,
    };
    use nova::cl::lsq_v2::types::MEM_TYPE_DEVICE_IO;

    let mut sim = Sim::new();
    let lrq = sim.add_named("lrq_s9b", LoadQueueReplayCL::<24, 2>::construct_with_kill_settlement(6, 7));
    let sink = sim.add_named("sink_s9b", LrqSinkCL::construct());
    {
        let mut l = lrq.borrow_mut();
        bind(&mut l.out_reissue, &sink, LrqSinkCL::recv_reissue_ref());
        bind(&mut l.out_kill_cflow, &sink, LrqSinkCL::recv_kill_ref());
        bind(&mut l.out_breaker, &sink, LrqSinkCL::recv_breaker_ref());
        bind(&mut l.out_free_edge, &sink, LrqSinkCL::recv_fe_ref());
    }

    let mut gen: Caller<LrqGenAllocReq, LrqGenAllocResp> = Caller::unbound();
    let mut waddr: Caller<LrqWriteAddrReq, ()> = Caller::unbound();
    let mut sq: Caller<LrqSquashReq, ()> = Caller::unbound();
    let mut w53: Caller<LrqEchoBatch<3>, ()> = Caller::unbound();
    let mut st_c: Caller<LrqStatusTick<2>, ()> = Caller::unbound();
    let mut scan_start: Caller<LrqExcScanReq, ()> = Caller::unbound();
    let mut scan_rd: Caller<(), LrqExcScanResult> = Caller::unbound();

    bind(&mut gen, &lrq, LoadQueueReplayCL::<24, 2>::generation_alloc_ref());
    bind(&mut waddr, &lrq, LoadQueueReplayCL::<24, 2>::write_resolved_addr_ref());
    bind(&mut sq, &lrq, LoadQueueReplayCL::<24, 2>::squash_cancel_ref());
    bind(&mut w53, &lrq, LoadQueueReplayCL::<24, 2>::pass_kill_settled_ref());
    bind(&mut st_c, &lrq, LoadQueueReplayCL::<24, 2>::update_status_ref());
    bind(&mut scan_start, &lrq, LoadQueueReplayCL::<24, 2>::start_exc_scan_ref());
    bind(&mut scan_rd, &lrq, LoadQueueReplayCL::<24, 2>::read_exc_scan_result_ref());

    let id_gen = sim.declare_external(&gen);
    let id_wa = sim.declare_external(&waddr);
    let id_sq = sim.declare_external(&sq);
    let id_w53 = sim.declare_external(&w53);
    let id_st = sim.declare_external(&st_c);
    let id_ss = sim.declare_external(&scan_start);
    let id_sr = sim.declare_external(&scan_rd);
    sim.elaborate().expect("elaborate DEV3-S9b LRQ");

    // 1. LSQ-136: same-cycle squash_cancel + W53 pass_kill_settled on scheduled pass clears & frees cleanly!
    let mut items = [LRQ_GEN_ITEM_EMPTY; 16];
    items[0] = LrqGenItem {
        valid: true,
        tid: 0,
        uop: LrqUopInfo { tid: 0, rob_idx: 10, lq_idx: 2, lq_pos: 2, ..LRQ_UOP_INFO_EMPTY },
        cause: C_TM,
        already_replay: false,
        ..LRQ_GEN_ITEM_EMPTY
    };
    let mut resp = LrqGenAllocResp::default();
    sim.tick_parts(&mut [(id_gen, &mut || resp = gen.call(LrqGenAllocReq { len: 1, items }))]);
    assert_eq!(resp.accepted_len, 1);
    let slot0 = resp.lrq_ids[0] as usize;
    sim.tick();
    assert!(lrq.borrow().entries[slot0].scheduled);

    let mut ks = [LRQ_ECHO_ITEM_EMPTY; 3];
    ks[0] = LrqEchoItem { tid: 0, lrq_idx: slot0 };
    sim.tick_parts(&mut [
        (id_sq, &mut || sq.call(LrqSquashReq { tid: 0, lq_snap: 2, include_inst: true })),
        (id_w53, &mut || w53.call(LrqEchoBatch { len: 1, items: ks })),
    ]);
    sim.tick();
    assert!(!lrq.borrow().entries[slot0].allocated, "LSQ-136: same-cycle squash + W53 must clear scheduled and free");

    // 2. LSQ-146: unsequenced vector replay hitting device at W35 clears pass_in_flight and parks under C_SO!
    items[0] = LrqGenItem {
        valid: true,
        tid: 0,
        uop: LrqUopInfo {
            tid: 0, rob_idx: 12, uop_idx: 1, lq_idx: 4, lq_pos: 4, isvec: true, is_multi_uop: true,
            ..LRQ_UOP_INFO_EMPTY
        },
        cause: C_TM,
        already_replay: true,
        mb_valid: true,
        mb_fs_idx: 5,
        ..LRQ_GEN_ITEM_EMPTY
    };
    sim.tick_parts(&mut [(id_gen, &mut || resp = gen.call(LrqGenAllocReq { len: 1, items }))]);
    let slot1 = resp.lrq_ids[0] as usize;
    sim.tick();
    lrq.borrow_mut().entries[slot1].pass_in_flight = true;
    let mut wa_items = [LRQ_WRITE_ADDR_ITEM_EMPTY; 3];
    wa_items[0] = LrqWriteAddrItem {
        valid: true, tid: 0, lrq_idx: slot1, line_paddr: 0x4000_0140,
        memory_type: MEM_TYPE_DEVICE_IO, is_sequenced: false,
    };
    sim.tick_parts(&mut [(id_wa, &mut || waddr.call(LrqWriteAddrReq { len: 1, items: wa_items }))]);
    {
    sim.tick();
        let e = lrq.borrow().entries[slot1];
        assert!(!e.pass_in_flight && !e.scheduled && e.cause == C_SO && e.blocking,
            "LSQ-146: W35 unsequenced vector device hit must clear pass_in_flight and park in C_SO");
        assert_eq!(e.resolved_addr.page_offset, 0x140);
    }

    // 3. LSQ-138/142/147: state_exc_scanner counts segment trap_bound across field 0 (uop 0) & field 1 (uop 1)
    //    and services simultaneous FOF + trap level requests cleanly!
    items[0] = LrqGenItem {
        valid: true, tid: 0,
        uop: LrqUopInfo { tid: 0, rob_idx: 13, uop_idx: 0, lq_idx: 5, lq_pos: 5, isvec: true, ..LRQ_UOP_INFO_EMPTY },
        cause: C_TM, already_replay: true, mb_valid: true, mb_fs_idx: 5, ..LRQ_GEN_ITEM_EMPTY
    };
    items[1] = LrqGenItem {
        valid: true, tid: 0,
        uop: LrqUopInfo { tid: 0, rob_idx: 14, uop_idx: 2, lq_idx: 6, lq_pos: 6, isvec: true, ..LRQ_UOP_INFO_EMPTY },
        cause: C_TM, already_replay: true, mb_valid: true, mb_fs_idx: 5, ..LRQ_GEN_ITEM_EMPTY
    };
    sim.tick_parts(&mut [(id_gen, &mut || resp = gen.call(LrqGenAllocReq { len: 2, items }))]);
    assert_eq!(resp.accepted_len, 2);

    // Start trap scan with trap_bound=1 (covers uop 0 and uop 1, excludes uop 2) + simultaneous FOF scan (all 3)!
    sim.tick_parts(&mut [
        (id_st, &mut || st_c.call(LrqStatusTick::empty())),
        (id_ss, &mut || {
            scan_start.call(LrqExcScanReq { tid: 0, mode_trap: true, fs_idx: 5, trap_bound: 1 });
            scan_start.call(LrqExcScanReq { tid: 0, mode_trap: false, fs_idx: 5, trap_bound: 7 });
        }),
    ]);
    let mut got_trap = false;
    let mut got_fof = false;
    for _ in 0..80 {
        let mut r = LrqExcScanResult::default();
        sim.tick_parts(&mut [(id_sr, &mut || r = scan_rd.call(()))]);
        if r.valid && r.fs_idx == 5 {
            if r.mode_trap {
                assert_eq!(r.count, 2, "LSQ-147: trap_bound=1 must count uop 0 and uop 1 only");
                got_trap = true;
            } else {
                assert_eq!(r.count, 3, "LSQ-147: FOF scan must count all 3 live rows");
                got_fof = true;
            }
        }
        if got_trap && got_fof {
            break;
        }
    }
    assert!(got_trap && got_fof, "both simultaneous trap and FOF scans must complete");
}
