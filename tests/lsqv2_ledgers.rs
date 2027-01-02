//! Slice 2 unit tests for LSQv2 order ledgers & StoreSet predictor:
//! - `VirtualLoadQueueCL` (Minimal, NT=2, completion-driven dequeue, amo_hold, echo-hold cancel,
//!   same-cycle cancel-dropped mark, pop_by_retire_pos, seed invariance).
//! - `VirtualStoreQueueCL` (22-field carve, separate RETIRE vs FREE/DEALLOC, FENCE/aq-load
//!   placeholders, zero-participation stores, cancel_after + I4 guard, trap vstart).
//! - `StoreSetV2CL` (violation training + strict mode, 2-slot LFST + NT=2 owner match,
//!   mark_store_addr_ready + mdp_wakeup + clear_lfst, replay_free resurrect, squash, free_store,
//!   VEC_LFST_ENABLE gating, threshold clear & strict decay).

use nova::cl::lsq_v2::config::{LOAD_INSERT_PORTS, STORE_INSERT_PORTS};
use ratchet::ProbeVal;
use nova::cl::lsq_v2::store_set::{
    MdpWakeupReq, SsAddrReadyItem, MDP_WAKEUP_EMPTY, SsAllocItem, SsAllocStoreReq, SsCheckReq, SsCheckResp,
    SsMarkAddrReadyReq, SsSquashReq, SsStoreKey, SsViolationReq, StoreSetV2CL,
    SS_ADDR_READY_ITEM_EMPTY, SS_ALLOC_ITEM_EMPTY,
};
use nova::cl::lsq_v2::vlq::{
    VirtualLoadQueueCL, VlqCancelAfterReq, VlqEnqAllocReq, VlqEnqAllocResp, VlqEnqItem,
    VlqEntryRef, VlqMarkCommittedReq, VlqMarkItem, VlqRetirePosReq, VLQ_ENQ_ITEM_EMPTY,
    VLQ_FS_IDX_INVALID, VLQ_MARK_ITEM_EMPTY,
};
use nova::cl::lsq_v2::vsq::{
    pure as vsq_pure, VirtualStoreQueueCL, VsqCancelAfterReq, VsqEnqAllocReq, VsqEnqAllocResp,
    VsqConsumedHeadsReq, VsqEnqItem, VsqEntryRef, VsqExecItem, VsqFreeNotifyReq, VsqIdLookupReq,
    VsqIdLookupResp,
    VsqRedirectCleanReq, VsqRetireWalkReq, VsqSetCanWbReq, VsqSetExecutedReq, VSQ_ENQ_ITEM_EMPTY,
    VSQ_EXEC_ITEM_EMPTY, VSQ_FAULT_NONE, VSQ_FREE_NOTIFY_EMPTY, VSQ_REDIRECT_CLEAN_EMPTY,
    VSQ_RETIRE_HEADS_MAX, VSQ_RETIRE_WALK_EMPTY, VSQ_SET_CAN_WB_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, PendingBatch, Sim};

// ---- Simple sink components for VSQ and StoreSet outbound callers ----

#[cl_component]
pub struct VsqSinkCL {
    #[state(default = [VSQ_SET_CAN_WB_EMPTY; 8])]
    pub can_wb_log: [VsqSetCanWbReq; 8],
    #[state(default = 0)]
    pub can_wb_cnt: usize,
    #[state(default = [VSQ_REDIRECT_CLEAN_EMPTY; 4])]
    pub redirect_log: [VsqRedirectCleanReq; 4],
    #[state(default = 0)]
    pub redirect_cnt: usize,
    #[state(default = [VSQ_FREE_NOTIFY_EMPTY; 8])]
    pub free_log: [VsqFreeNotifyReq; 8],
    #[state(default = 0)]
    pub free_cnt: usize,

    #[pending]
    p_can_wb: PendingBatch<VsqSetCanWbReq, 4>,
    #[pending]
    p_redirect: PendingBatch<VsqRedirectCleanReq, 4>,
    #[pending]
    p_free: PendingBatch<VsqFreeNotifyReq, 4>,
    #[pending]
    p_consumed: PendingBatch<VsqConsumedHeadsReq, 4>,
}

impl VsqSinkCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl VsqSinkCL {
    #[callee]
    pub fn recv_can_wb(&mut self, req: VsqSetCanWbReq) {
        self.p_can_wb.push(req);
    }

    #[callee]
    pub fn recv_redirect(&mut self, req: VsqRedirectCleanReq) {
        self.p_redirect.push(req);
    }

    #[callee]
    pub fn recv_free(&mut self, req: VsqFreeNotifyReq) {
        self.p_free.push(req);
    }
    #[callee]
    pub fn recv_consumed(&mut self, req: VsqConsumedHeadsReq) {
        self.p_consumed.push(req);
    }

    #[commit]
    pub fn commit_logs(&mut self) {
        for r in self.p_can_wb.drain() {
            if self.can_wb_cnt < 8 {
                self.can_wb_log[self.can_wb_cnt] = r;
                self.can_wb_cnt += 1;
            }
        }
        for r in self.p_redirect.drain() {
            if self.redirect_cnt < 4 {
                self.redirect_log[self.redirect_cnt] = r;
                self.redirect_cnt += 1;
            }
        }
        for r in self.p_free.drain() {
            if self.free_cnt < 8 {
                self.free_log[self.free_cnt] = r;
                self.free_cnt += 1;
            }
        }
    }
}

#[cl_component]
pub struct MdpWakeSinkCL {
    #[state(default = [MDP_WAKEUP_EMPTY; 8])]
    pub log: [MdpWakeupReq; 8],
    #[state(default = 0)]
    pub cnt: usize,

    #[pending]
    p_in: PendingBatch<MdpWakeupReq, 4>,
}

impl MdpWakeSinkCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl MdpWakeSinkCL {
    #[callee]
    pub fn recv_wakeup(&mut self, req: MdpWakeupReq) {
        self.p_in.push(req);
    }

    #[commit]
    pub fn commit_logs(&mut self) {
        for r in self.p_in.drain() {
            if self.cnt < 8 {
                self.log[self.cnt] = r;
                self.cnt += 1;
            }
        }
    }
}

// ============================================================================
// 1. VirtualLoadQueueCL tests
// ============================================================================

fn run_vlq_lifecycle(seed: Option<u64>) -> (u64, u64, u64) {
    let mut sim = Sim::new();
    if let Some(s) = seed {
        sim.set_sched_seed(s);
    }
    let vlq = sim.add_named("vlq", VirtualLoadQueueCL::<24, 1>::construct());

    let mut enq: Caller<VlqEnqAllocReq, VlqEnqAllocResp> = Caller::unbound();
    let mut mark: Caller<VlqMarkCommittedReq, ()> = Caller::unbound();
    let mut cancel: Caller<VlqCancelAfterReq, ()> = Caller::unbound();
    let mut amo_rel: Caller<VlqEntryRef, ()> = Caller::unbound();
    let mut free_edge: Caller<VlqEntryRef, ()> = Caller::unbound();
    let mut retire: Caller<VlqRetirePosReq, ()> = Caller::unbound();
    let mut wb_pos: Caller<usize, u64> = Caller::unbound();

    bind(&mut enq, &vlq, VirtualLoadQueueCL::<24, 1>::enq_alloc_ref());
    bind(
        &mut mark,
        &vlq,
        VirtualLoadQueueCL::<24, 1>::mark_committed_ref(),
    );
    bind(
        &mut cancel,
        &vlq,
        VirtualLoadQueueCL::<24, 1>::cancel_after_ref(),
    );
    bind(
        &mut amo_rel,
        &vlq,
        VirtualLoadQueueCL::<24, 1>::release_amo_hold_ref(),
    );
    bind(
        &mut free_edge,
        &vlq,
        VirtualLoadQueueCL::<24, 1>::deliver_lq_free_edge_ref(),
    );
    bind(
        &mut retire,
        &vlq,
        VirtualLoadQueueCL::<24, 1>::pop_by_retire_pos_ref(),
    );
    bind(&mut wb_pos, &vlq, VirtualLoadQueueCL::<24, 1>::ld_wb_pos_ref());

    let id_enq = sim.declare_external(&enq);
    let id_mark = sim.declare_external(&mark);
    let id_cancel = sim.declare_external(&cancel);
    let id_amo = sim.declare_external(&amo_rel);
    let id_fe = sim.declare_external(&free_edge);
    let id_ret = sim.declare_external(&retire);
    let id_wb = sim.declare_external(&wb_pos);
    sim.elaborate().expect("elaborate VLQ");

    // Cycle 0: Enqueue 3 loads: pos 0 (normal, rob 1), pos 1 (AMO, rob 2), pos 2 (normal, rob 3).
    let mut items = [VLQ_ENQ_ITEM_EMPTY; LOAD_INSERT_PORTS];
    items[0] = VlqEnqItem {
        tid: 0,
        rob_idx: 1,
        isvec: false,
        is_amo: false,
        fs_idx: VLQ_FS_IDX_INVALID,
        ..VLQ_ENQ_ITEM_EMPTY
    };
    items[1] = VlqEnqItem {
        tid: 0,
        rob_idx: 2,
        isvec: false,
        is_amo: true,
        fs_idx: VLQ_FS_IDX_INVALID,
        ..VLQ_ENQ_ITEM_EMPTY
    };
    items[2] = VlqEnqItem {
        tid: 0,
        rob_idx: 3,
        isvec: false,
        is_amo: false,
        fs_idx: VLQ_FS_IDX_INVALID,
        ..VLQ_ENQ_ITEM_EMPTY
    };
    sim.tick_parts(&mut [(id_enq, &mut || {
        let resp = enq.call(VlqEnqAllocReq {
            tid: 0,
            len: 3,
            items,
        });
        assert!(resp.accepted);
        assert_eq!(resp.positions[0], 0);
        assert_eq!(resp.positions[1], 1);
        assert_eq!(resp.positions[2], 2);
    })]);

    // Cycle 1: Mark pos 0 and pos 1 committed.
    let mut marks = [VLQ_MARK_ITEM_EMPTY; 4];
    marks[0] = VlqMarkItem {
        tid: 0,
        pos: 0,
        rob_idx: 1,
        fault_echo_hold: false,
        debug_paddr: 0x1000,
    };
    marks[1] = VlqMarkItem {
        tid: 0,
        pos: 1,
        rob_idx: 2,
        fault_echo_hold: false,
        debug_paddr: 0x1008,
    };
    sim.tick_parts(&mut [(id_mark, &mut || {
        mark.call(VlqMarkCommittedReq {
            tid: 0,
            len: 2,
            marks,
        });
    })]);

    // Cycle 2: pos 0 dequeues at commit, pos 1 held by amo_hold.
    // Simultaneously cancel pos 2 AND present a same-cycle mark for pos 2 (must be dropped!).
    // Also deliver vacuous lq_free_edge for pos 2 (visible from NEXT pass, not this pass).
    let mut m2 = [VLQ_MARK_ITEM_EMPTY; 4];
    m2[0] = VlqMarkItem {
        tid: 0,
        pos: 2,
        rob_idx: 3,
        fault_echo_hold: false,
        debug_paddr: 0x1010,
    };
    sim.tick_parts(&mut [
        (id_cancel, &mut || {
            cancel.call(VlqCancelAfterReq {
                tid: 0,
                boundary_rob_idx: 3,
                boundary_pos: 2,
                include_inst: true,
            });
        }),
        (id_mark, &mut || {
            mark.call(VlqMarkCommittedReq {
                tid: 0,
                len: 1,
                marks: m2,
            });
        }),
        (id_fe, &mut || {
            free_edge.call(VlqEntryRef { tid: 0, pos: 2 });
        }),
    ]);

    // Cycle 3: ld_wb_pos is 1 (pos 0 freed, pos 1 still held by amo_hold).
    // Retire pos 0 and pos 1 (pos 1 covered by amo_hold exemption!). Release amo_hold on pos 1.
    sim.tick_parts(&mut [
        (id_wb, &mut || assert_eq!(wb_pos.call(0), 1)),
        (id_ret, &mut || {
            retire.call(VlqRetirePosReq {
                tid: 0,
                youngest_seqnum: ProbeVal::new(2),
                retire_pos: 1,
            });
        }),
        (id_amo, &mut || amo_rel.call(VlqEntryRef { tid: 0, pos: 1 })),
    ]);

    // Cycle 4: amo_hold released at cycle 4 COMMIT (after step 2 scan), so at cycle 5 COMMIT
    // both pos 1 (amo_hold cleared) and pos 2 (cancel hole with echo_released) dequeue!
    sim.tick();
    sim.tick();

    let mut final_wb = 0;
    sim.tick_parts(&mut [(id_wb, &mut || final_wb = wb_pos.call(0))]);
    assert_eq!(final_wb, 3);
    let b = vlq.borrow();
    assert_eq!(b.cancel_count_total.get()[0], 1);
    assert_eq!(b.cancel_dropped_marks.get()[0], 1);
    (final_wb, b.cancel_count_total.get()[0], b.cancel_dropped_marks.get()[0])
}

#[test]
fn vlq_lifecycle_amo_hold_cancel_echo_and_seed_invariance() {
    let base = run_vlq_lifecycle(None);
    assert_eq!(base, run_vlq_lifecycle(Some(42)));
    assert_eq!(base, run_vlq_lifecycle(Some(7)));
}

#[test]
#[should_panic(expected = "non-exempt un-dequeued entry")]
fn vlq_retire_pos_panics_on_uncompleted_non_exempt_entry() {
    let mut sim = Sim::new();
    let vlq = sim.add_named("vlq", VirtualLoadQueueCL::<24, 1>::construct());
    let mut enq: Caller<VlqEnqAllocReq, VlqEnqAllocResp> = Caller::unbound();
    let mut retire: Caller<VlqRetirePosReq, ()> = Caller::unbound();
    bind(&mut enq, &vlq, VirtualLoadQueueCL::<24, 1>::enq_alloc_ref());
    bind(
        &mut retire,
        &vlq,
        VirtualLoadQueueCL::<24, 1>::pop_by_retire_pos_ref(),
    );
    let id_enq = sim.declare_external(&enq);
    let id_ret = sim.declare_external(&retire);
    sim.elaborate().expect("elaborate");

    let mut items = [VLQ_ENQ_ITEM_EMPTY; LOAD_INSERT_PORTS];
    items[0] = VlqEnqItem {
        tid: 0,
        rob_idx: 1,
        isvec: false,
        is_amo: false,
        fs_idx: VLQ_FS_IDX_INVALID,
        ..VLQ_ENQ_ITEM_EMPTY
    };
    sim.tick_parts(&mut [(id_enq, &mut || {
        let _ = enq.call(VlqEnqAllocReq {
            tid: 0,
            len: 1,
            items,
        });
    })]);
    // Retiring pos 0 while still un-committed and non-exempt must panic.
    sim.tick_parts(&mut [(id_ret, &mut || {
        retire.call(VlqRetirePosReq {
            tid: 0,
            youngest_seqnum: ProbeVal::new(1),
            retire_pos: 0,
        });
    })]);
    sim.tick();
}

// ============================================================================
// 2. VirtualStoreQueueCL tests
// ============================================================================

#[test]
fn vsq_retire_vs_dealloc_placeholders_zero_part_and_cancel() {
    assert_eq!(vsq_pure::store_trap_vstart(2, 32), 8); // VLEN=128, SEW=32 -> 4 elems/chunk * 2

    let mut sim = Sim::new();
    let vsq = sim.add_named("vsq", VirtualStoreQueueCL::<32, 1>::construct());
    let sink = sim.add_named("sink", VsqSinkCL::construct());

    {
        let mut v = vsq.borrow_mut();
        bind(&mut v.out_set_can_wb, &sink, VsqSinkCL::recv_can_wb_ref());
        bind(
            &mut v.out_redirect_clean,
            &sink,
            VsqSinkCL::recv_redirect_ref(),
        );
        bind(&mut v.out_free_notify, &sink, VsqSinkCL::recv_free_ref());
        bind(&mut v.out_consumed_heads, &sink, VsqSinkCL::recv_consumed_ref());
    }

    let mut enq: Caller<VsqEnqAllocReq, VsqEnqAllocResp> = Caller::unbound();
    let mut exec: Caller<VsqSetExecutedReq, ()> = Caller::unbound();
    let mut bp: Caller<VsqEntryRef, ()> = Caller::unbound();
    let mut ret: Caller<VsqRetireWalkReq, ()> = Caller::unbound();
    let mut drained: Caller<VsqEntryRef, ()> = Caller::unbound();
    let mut resp_set: Caller<VsqEntryRef, ()> = Caller::unbound();
    let mut resp_clr: Caller<VsqEntryRef, ()> = Caller::unbound();
    let mut cancel: Caller<VsqCancelAfterReq, ()> = Caller::unbound();
    let mut lookup: Caller<VsqIdLookupReq, VsqIdLookupResp> = Caller::unbound();

    bind(&mut enq, &vsq, VirtualStoreQueueCL::<32, 1>::enq_alloc_ref());
    bind(
        &mut exec,
        &vsq,
        VirtualStoreQueueCL::<32, 1>::set_executed_ref(),
    );
    bind(
        &mut bp,
        &vsq,
        VirtualStoreQueueCL::<32, 1>::set_barrier_processed_ref(),
    );
    bind(
        &mut ret,
        &vsq,
        VirtualStoreQueueCL::<32, 1>::retire_walk_ref(),
    );
    bind(
        &mut drained,
        &vsq,
        VirtualStoreQueueCL::<32, 1>::uop_drained_ref(),
    );
    bind(
        &mut resp_set,
        &vsq,
        VirtualStoreQueueCL::<32, 1>::set_resp_pending_ref(),
    );
    bind(
        &mut resp_clr,
        &vsq,
        VirtualStoreQueueCL::<32, 1>::clear_resp_pending_ref(),
    );
    bind(
        &mut cancel,
        &vsq,
        VirtualStoreQueueCL::<32, 1>::cancel_after_ref(),
    );
    bind(
        &mut lookup,
        &vsq,
        VirtualStoreQueueCL::<32, 1>::vsq_id_of_ref(),
    );

    let id_enq = sim.declare_external(&enq);
    let id_exec = sim.declare_external(&exec);
    let id_bp = sim.declare_external(&bp);
    let id_ret = sim.declare_external(&ret);
    let id_dr = sim.declare_external(&drained);
    let id_rs = sim.declare_external(&resp_set);
    let id_rc = sim.declare_external(&resp_clr);
    let id_can = sim.declare_external(&cancel);
    let id_lkp = sim.declare_external(&lookup);
    sim.elaborate().expect("elaborate VSQ");

    // Cycle 0: Enqueue 4 entries:
    // pos 0: normal scalar store (rob 1, nsLsElem 2)
    // pos 1: FENCE placeholder (rob 2, nsLsElem 0, barrier=true, is_fence=true)
    // pos 2: zero-participation vector store (rob 3, nsLsElem 4)
    // pos 3: younger speculative store (rob 4, nsLsElem 2) to be canceled
    let mut items = [VSQ_ENQ_ITEM_EMPTY; STORE_INSERT_PORTS];
    items[0] = VsqEnqItem {
        tid: 0,
        rob_idx: 1,
        uop_idx: 0,
        ns_ls_elem: 2,
        ..VSQ_ENQ_ITEM_EMPTY
    };
    items[1] = VsqEnqItem {
        tid: 0,
        rob_idx: 2,
        uop_idx: 0,
        ns_ls_elem: 0,
        barrier: true,
        is_fence: true,
        ..VSQ_ENQ_ITEM_EMPTY
    };
    items[2] = VsqEnqItem {
        tid: 0,
        rob_idx: 3,
        uop_idx: 0,
        ns_ls_elem: 4,
        ..VSQ_ENQ_ITEM_EMPTY
    };
    items[3] = VsqEnqItem {
        tid: 0,
        rob_idx: 4,
        uop_idx: 0,
        ns_ls_elem: 2,
        ..VSQ_ENQ_ITEM_EMPTY
    };
    sim.tick_parts(&mut [(id_enq, &mut || {
        let r = enq.call(VsqEnqAllocReq {
            tid: 0,
            len: 4,
            items,
        });
        assert!(r.accepted);
        assert_eq!(r.positions[0], 0);
        assert_eq!(r.positions[3], 3);
    })]);

    // Cycle 1: Mark pos 0 executed, pos 1 barrier_processed, pos 2 zero-participation executed;
    // verify vsq_id_of(0, rob=3, uop=0) resolves to pos 2.
    let mut execs = [VSQ_EXEC_ITEM_EMPTY; 5];
    execs[0] = VsqExecItem {
        tid: 0,
        pos: 0,
        uop_idx: 0,
        zero_participation: false,
        fault: VSQ_FAULT_NONE,
    };
    execs[1] = VsqExecItem {
        tid: 0,
        pos: 2,
        uop_idx: 0,
        zero_participation: true,
        fault: VSQ_FAULT_NONE,
    };
    sim.tick_parts(&mut [
        (id_exec, &mut || {
            exec.call(VsqSetExecutedReq {
                tid: 0,
                len: 2,
                items: execs,
            })
        }),
        (id_bp, &mut || bp.call(VsqEntryRef { tid: 0, pos: 1 })),
        (id_lkp, &mut || {
            let l = lookup.call(VsqIdLookupReq {
                tid: 0,
                rob_idx: 3,
                uop_idx: 0,
            });
            assert!(l.found);
            assert_eq!(l.pos, 2);
        }),
    ]);

    // Cycle 2: Retire rob 1, 2, 3 with retire_ready_pos = 1 (covers pos 0; pos 1 is placeholder,
    // pos 2 is zero-participation so both pass!). Cancel pos 3.
    let mut heads = [0u32; VSQ_RETIRE_HEADS_MAX];
    heads[0] = 1;
    heads[1] = 2;
    heads[2] = 3;
    sim.tick_parts(&mut [
        (id_ret, &mut || {
            ret.call(VsqRetireWalkReq {
                tid: 0,
                youngest_seqnum: ProbeVal::new(3),
                retire_pos: 2,
                rob_head_len: 3,
                rob_heads: heads,
                retire_ready_pos: 1,
                resp_frontier_pos: 1,
                rob_head: 0,
                blocked_pos: u64::MAX,
                data_ready_pos: 0,
                ld_wb_pos: u64::MAX,
            })
        }),
        (id_can, &mut || {
            cancel.call(VsqCancelAfterReq {
                tid: 0,
                boundary_rob_idx: 4,
                vsq_snap: 3,
                include: true,
            })
        }),
    ]);

    // Cycle 3: COMMIT runs retire_walk + cancel_after.
    // retire_ptr should advance to 4 (3 retired + 1 marked skip), while dealloc_ptr stays 0
    // because pos 0 hasn't drained yet!
    // Also mark resp_pending on pos 0, then arm uop_drained on pos 0.
    sim.tick_parts(&mut [
        (id_rs, &mut || resp_set.call(VsqEntryRef { tid: 0, pos: 0 })),
        (id_dr, &mut || drained.call(VsqEntryRef { tid: 0, pos: 0 })),
    ]);
    assert_eq!(vsq.borrow().retire_ptr[0], 4);
    assert_eq!(vsq.borrow().dealloc_ptr[0], 0);

    // Cycle 4: pos 0 still held by resp_pending; clear resp_pending now.
    sim.tick_parts(&mut [(id_rc, &mut || {
        resp_clr.call(VsqEntryRef { tid: 0, pos: 0 })
    })]);
    assert_eq!(vsq.borrow().dealloc_ptr[0], 0);

    // Cycle 5: pos 0 frees (trigger a) -> pos 1 frees (trigger b FENCE) -> pos 2 frees
    // (trigger b zero-part) -> pos 3 frees (landing c cancel-marked)!
    sim.tick();
    assert_eq!(vsq.borrow().dealloc_ptr[0], 4);

    // One more tick so sink commits the emitted out_free_notify & out_set_can_wb.
    sim.tick();
    let sb = sink.borrow();
    assert_eq!(sb.can_wb_cnt, 1);
    assert_eq!(sb.can_wb_log[0].len, 1); // Only pos 0 emits set_can_wb (not FENCE or zero-part)
    assert_eq!(sb.can_wb_log[0].positions[0], 0);
    assert_eq!(sb.redirect_cnt, 1);
    assert_eq!(sb.redirect_log[0].vsq_snap, 3);
    assert_eq!(sb.free_cnt, 1);
    assert_eq!(sb.free_log[0].len, 4);
}

#[test]
fn vsq_cancel_boundary_below_retire_safe_arm_i4() {
    let mut sim = Sim::new();
    let vsq = sim.add_named("vsq", VirtualStoreQueueCL::<32, 1>::construct());
    let sink = sim.add_named("sink", VsqSinkCL::construct());
    {
        let mut v = vsq.borrow_mut();
        bind(&mut v.out_set_can_wb, &sink, VsqSinkCL::recv_can_wb_ref());
        bind(
            &mut v.out_redirect_clean,
            &sink,
            VsqSinkCL::recv_redirect_ref(),
        );
        bind(&mut v.out_free_notify, &sink, VsqSinkCL::recv_free_ref());
        bind(&mut v.out_consumed_heads, &sink, VsqSinkCL::recv_consumed_ref());
    }
    let mut enq: Caller<VsqEnqAllocReq, VsqEnqAllocResp> = Caller::unbound();
    let mut exec: Caller<VsqSetExecutedReq, ()> = Caller::unbound();
    let mut ret: Caller<VsqRetireWalkReq, ()> = Caller::unbound();
    let mut cancel: Caller<VsqCancelAfterReq, ()> = Caller::unbound();
    bind(&mut enq, &vsq, VirtualStoreQueueCL::<32, 1>::enq_alloc_ref());
    bind(
        &mut exec,
        &vsq,
        VirtualStoreQueueCL::<32, 1>::set_executed_ref(),
    );
    bind(
        &mut ret,
        &vsq,
        VirtualStoreQueueCL::<32, 1>::retire_walk_ref(),
    );
    bind(
        &mut cancel,
        &vsq,
        VirtualStoreQueueCL::<32, 1>::cancel_after_ref(),
    );
    let id_enq = sim.declare_external(&enq);
    let id_exec = sim.declare_external(&exec);
    let id_ret = sim.declare_external(&ret);
    let id_can = sim.declare_external(&cancel);
    sim.elaborate().expect("elaborate");

    let mut items = [VSQ_ENQ_ITEM_EMPTY; STORE_INSERT_PORTS];
    items[0] = VsqEnqItem {
        tid: 0,
        rob_idx: 1,
        uop_idx: 0,
        ns_ls_elem: 2,
        ..VSQ_ENQ_ITEM_EMPTY
    };
    sim.tick_parts(&mut [(id_enq, &mut || {
        let _ = enq.call(VsqEnqAllocReq {
            tid: 0,
            len: 1,
            items,
        });
    })]);
    let mut execs = [VSQ_EXEC_ITEM_EMPTY; 5];
    execs[0] = VsqExecItem {
        tid: 0,
        pos: 0,
        uop_idx: 0,
        zero_participation: false,
        fault: VSQ_FAULT_NONE,
    };
    sim.tick_parts(&mut [(id_exec, &mut || {
        exec.call(VsqSetExecutedReq {
            tid: 0,
            len: 1,
            items: execs,
        })
    })]);
    let mut heads = [0u32; VSQ_RETIRE_HEADS_MAX];
    heads[0] = 1;
    sim.tick_parts(&mut [(id_ret, &mut || {
        ret.call(VsqRetireWalkReq {
            tid: 0,
            youngest_seqnum: ProbeVal::new(1),
            retire_pos: 0,
            rob_head_len: 1,
            rob_heads: heads,
            retire_ready_pos: 1,
            resp_frontier_pos: 0,
            rob_head: 0,
            blocked_pos: u64::MAX,
            data_ready_pos: 0,
            ld_wb_pos: u64::MAX,
        })
    })]);
    // Now pos 0 has canWB = true and is retired; a cancel
    // boundary below the retire pointer marks zero retired
    // entries (DEV2-S4 safe arm, VSQ §3.3).
    sim.tick_parts(&mut [(id_can, &mut || {
        cancel.call(VsqCancelAfterReq {
            tid: 0,
            boundary_rob_idx: 1,
            vsq_snap: 0,
            include: true,
        })
    })]);
    sim.tick();
    let v = vsq.borrow();
    assert!(v.entries[0].can_wb, "canWB entry touched by cancel");
    assert!(!v.entries[0].marked, "retired entry marked by cancel");
}

// ============================================================================
// 3. StoreSetV2CL tests
// ============================================================================

#[test]
fn storeset_train_strict_lfst_wakeup_replay_squash_and_vec_gate() {
    let mut sim = Sim::new();
    // Small clear_threshold=100, strict_reset_period=100 for deterministic testing.
    let ss = sim.add_named("ss", StoreSetV2CL::<32, 2>::construct(false, 100, 100));
    let sink = sim.add_named("wake_sink", MdpWakeSinkCL::construct());
    bind(
        &mut ss.borrow_mut().out_mdp_wakeup,
        &sink,
        MdpWakeSinkCL::recv_wakeup_ref(),
    );

    let mut check: Caller<SsCheckReq, SsCheckResp> = Caller::unbound();
    let mut alloc: Caller<SsAllocStoreReq, ()> = Caller::unbound();
    let mut viol: Caller<SsViolationReq, ()> = Caller::unbound();
    let mut ready: Caller<SsMarkAddrReadyReq, ()> = Caller::unbound();
    let mut replay: Caller<SsStoreKey, ()> = Caller::unbound();
    let mut squash: Caller<SsSquashReq, ()> = Caller::unbound();
    let mut free_st: Caller<SsStoreKey, ()> = Caller::unbound();
    let mut set_vec: Caller<bool, ()> = Caller::unbound();

    bind(&mut check, &ss, StoreSetV2CL::<32, 2>::check_inst_ref());
    bind(&mut alloc, &ss, StoreSetV2CL::<32, 2>::alloc_store_ref());
    bind(&mut viol, &ss, StoreSetV2CL::<32, 2>::violation_ref());
    bind(
        &mut ready,
        &ss,
        StoreSetV2CL::<32, 2>::mark_store_addr_ready_ref(),
    );
    bind(&mut replay, &ss, StoreSetV2CL::<32, 2>::replay_free_ref());
    bind(&mut squash, &ss, StoreSetV2CL::<32, 2>::squash_ref());
    bind(&mut free_st, &ss, StoreSetV2CL::<32, 2>::free_store_ref());
    bind(
        &mut set_vec,
        &ss,
        StoreSetV2CL::<32, 2>::set_vec_lfst_enable_ref(),
    );

    let id_chk = sim.declare_external(&check);
    let id_all = sim.declare_external(&alloc);
    let id_vio = sim.declare_external(&viol);
    let id_rdy = sim.declare_external(&ready);
    let id_rpl = sim.declare_external(&replay);
    let id_sq = sim.declare_external(&squash);
    let id_fs = sim.declare_external(&free_st);
    let id_ve = sim.declare_external(&set_vec);
    sim.elaborate().expect("elaborate StoreSetV2CL");

    let st_pc = 0x8000_0100u64;
    let ld_pc = 0x8000_0108u64;

    // Cycle 0: Dispatch scalar store (tid 0, vsq_id 1) + vector store (tid 0, vsq_id 2, vec_lfst_en=0 -> skipped).
    let mut items = [SS_ALLOC_ITEM_EMPTY; STORE_INSERT_PORTS];
    items[0] = SsAllocItem {
        tid: 0,
        pc: st_pc,
        vsq_id: 1,
        rob_idx: 1,
        is_vector_uop: false,
    };
    items[1] = SsAllocItem {
        tid: 0,
        pc: 0x8000_0200,
        vsq_id: 2,
        rob_idx: 2,
        is_vector_uop: true,
    };
    sim.tick_parts(&mut [(id_all, &mut || {
        alloc.call(SsAllocStoreReq {
            tid: 0,
            len: 2,
            items,
        })
    })]);

    // Cycle 1: First RAW violation between vsq_id 1 and ld_pc -> assigns LRU SSID 0, strict=false.
    sim.tick_parts(&mut [(id_vio, &mut || {
        viol.call(SsViolationReq {
            tid: 0,
            store_vsq_id: 1,
            load_pc: ld_pc,
        })
    })]);

    // Cycle 2: Verify SSIT hit with strict=false; dispatch another instance of st_pc (vsq_id 3)
    // AND trigger second violation -> sets strict=true on ld_pc!
    let mut items2 = [SS_ALLOC_ITEM_EMPTY; STORE_INSERT_PORTS];
    items2[0] = SsAllocItem {
        tid: 0,
        pc: st_pc,
        vsq_id: 3,
        rob_idx: 3,
        is_vector_uop: false,
    };
    sim.tick_parts(&mut [
        (id_chk, &mut || {
            let r = check.call(SsCheckReq { tid: 0, pc: ld_pc });
            assert!(r.ssit_hit);
            assert!(!r.strict);
            assert!(!r.lfst_valid);
        }),
        (id_all, &mut || {
            alloc.call(SsAllocStoreReq {
                tid: 0,
                len: 1,
                items: items2,
            })
        }),
        (id_vio, &mut || {
            viol.call(SsViolationReq {
                tid: 0,
                store_vsq_id: 1,
                load_pc: ld_pc,
            })
        }),
    ]);

    // Cycle 3: check_inst for tid 0 sees strict=true and lfst_valid=true (vsq_id 3);
    // tid 1 does NOT see tid 0's LFST entry.
    // Fire mark_store_addr_ready(0, 3) -> emits mdp_wakeup and clears LFST slot!
    let mut marks = [SS_ADDR_READY_ITEM_EMPTY; 4];
    marks[0] = SsAddrReadyItem { tid: 0, vsq_id: 3 };
    sim.tick_parts(&mut [
        (id_chk, &mut || {
            let r0 = check.call(SsCheckReq { tid: 0, pc: ld_pc });
            assert!(r0.ssit_hit && r0.strict && r0.lfst_valid);
            assert_eq!(r0.producer_sq_idx, 3);
            let r1 = check.call(SsCheckReq { tid: 1, pc: ld_pc });
            assert!(!r1.lfst_valid);
        }),
        (id_rdy, &mut || {
            ready.call(SsMarkAddrReadyReq { len: 1, marks })
        }),
    ]);

    // Cycle 4: LFST slot for vsq_id 3 is cleared; fire replay_free(0, 3) to resurrect it!
    sim.tick_parts(&mut [
        (id_chk, &mut || {
            let r0 = check.call(SsCheckReq { tid: 0, pc: ld_pc });
            assert!(!r0.lfst_valid);
        }),
        (id_rpl, &mut || {
            replay.call(SsStoreKey { tid: 0, vsq_id: 3 })
        }),
    ]);

    // Cycle 5: LFST slot resurrected! Now squash from vsq_id 3 -> clears LFST unconditionally,
    // preserves SSIT.strict; also free_store(0, 1) and enable vec_lfst_enable=true.
    sim.tick_parts(&mut [
        (id_chk, &mut || {
            let r0 = check.call(SsCheckReq { tid: 0, pc: ld_pc });
            assert!(r0.lfst_valid);
            assert_eq!(r0.producer_sq_idx, 3);
        }),
        (id_sq, &mut || {
            squash.call(SsSquashReq {
                tid: 0,
                squashed_sq_idx: 3,
                include: true,
            })
        }),
        (id_fs, &mut || {
            free_st.call(SsStoreKey { tid: 0, vsq_id: 1 })
        }),
        (id_ve, &mut || set_vec.call(true)),
    ]);

    // Cycle 6: Verify LFST cleared, strict preserved, clear_lfst_fires == 2, mdp_wakeup delivered.
    sim.tick_parts(&mut [(id_chk, &mut || {
        let r0 = check.call(SsCheckReq { tid: 0, pc: ld_pc });
        assert!(r0.ssit_hit && r0.strict && !r0.lfst_valid);
    })]);
    assert_eq!(ss.borrow().clear_lfst_fires, 2);
    assert!(ss.borrow().vec_lfst_enable);
    assert_eq!(sink.borrow().cnt, 1);
    assert_eq!(sink.borrow().log[0].items[0].vsq_id, 3);
}



// =========================================================================
// DEV3-S2: VLQ & VSQ Ledger Modernization Tests
// =========================================================================

#[test]
fn dev3_s2_vlq120_two_age_wraps_separate_slot_cursor() {
    let mut sim = Sim::new();
    let vlq = sim.add(VirtualLoadQueueCL::<120, 1>::construct());

    let mut enq: Caller<VlqEnqAllocReq, VlqEnqAllocResp> = Caller::unbound();
    let mut mark: Caller<VlqMarkCommittedReq, ()> = Caller::unbound();
    let mut deq_slot: Caller<usize, usize> = Caller::unbound();
    let mut ld_wb_ptr: Caller<usize, u32> = Caller::unbound();
    let mut enq_pos: Caller<usize, u64> = Caller::unbound();

    bind(&mut enq, &vlq, VirtualLoadQueueCL::<120, 1>::enq_alloc_ref());
    bind(&mut mark, &vlq, VirtualLoadQueueCL::<120, 1>::mark_committed_ref());
    bind(&mut deq_slot, &vlq, VirtualLoadQueueCL::<120, 1>::deq_slot_ref());
    bind(&mut ld_wb_ptr, &vlq, VirtualLoadQueueCL::<120, 1>::ld_wb_ptr_ref());
    bind(&mut enq_pos, &vlq, VirtualLoadQueueCL::<120, 1>::enq_pos_ref());

    let id_enq = sim.declare_external(&enq);
    let id_mark = sim.declare_external(&mark);
    let id_slot = sim.declare_external(&deq_slot);
    let id_age = sim.declare_external(&ld_wb_ptr);
    let id_epos = sim.declare_external(&enq_pos);
    sim.elaborate().expect("elaborate VLQ120");

    // 256 batches * 4 = 1024 allocations (2 full 9-bit LQIdW age wraps on depth 120).
    for batch in 0..256u32 {
        let mut items = [VLQ_ENQ_ITEM_EMPTY; LOAD_INSERT_PORTS];
        for i in 0..LOAD_INSERT_PORTS {
            items[i] = VlqEnqItem {
                tid: 0,
                rob_idx: batch * 4 + i as u32,
                ..VLQ_ENQ_ITEM_EMPTY
            };
        }
        let mut resp = VlqEnqAllocResp::default();
        sim.tick_parts(&mut [(id_enq, &mut || {
            resp = enq.call(VlqEnqAllocReq { tid: 0, len: LOAD_INSERT_PORTS, items });
        })]);
        assert!(resp.accepted);

        let mut marks = [VLQ_MARK_ITEM_EMPTY; 4];
        for i in 0..LOAD_INSERT_PORTS {
            marks[i] = VlqMarkItem {
                tid: 0,
                pos: resp.positions[i],
                rob_idx: batch * 4 + i as u32,
                fault_echo_hold: false,
                debug_paddr: 0,
            };
        }
        sim.tick_parts(&mut [(id_mark, &mut || {
            mark.call(VlqMarkCommittedReq { tid: 0, len: LOAD_INSERT_PORTS, marks });
        })]);
        sim.tick();

        if batch == 127 {
            let mut slot = 0usize;
            let mut age = 0u32;
            let mut pos = 0u64;
            sim.tick_parts(&mut [
                (id_slot, &mut || { slot = deq_slot.call(0); }),
                (id_age, &mut || { age = ld_wb_ptr.call(0); }),
                (id_epos, &mut || { pos = enq_pos.call(0); }),
            ]);
            assert_eq!(pos, 512);
            assert_eq!(age, 0, "after 512 allocs, 9-bit LQIdW age wraps to 0");
            assert_eq!(slot, 32, "after 512 allocs on VLQ120, physical slot must be 512 % 120 = 32");
        }
    }

    let mut slot = 0usize;
    let mut age = 0u32;
    sim.tick_parts(&mut [
        (id_slot, &mut || { slot = deq_slot.call(0); }),
        (id_age, &mut || { age = ld_wb_ptr.call(0); }),
    ]);
    assert_eq!(age, 0, "after 1024 allocs (2 wraps), age wraps to 0");
    assert_eq!(slot, 64, "after 1024 allocs on VLQ120, physical slot must be 1024 % 120 = 64");
}

#[test]
fn dev3_s2_vlq_w50_split_planes_marks_and_walk_chunk() {
    use nova::cl::lsq_v2::vlq::{
        VlqCflowBirthReq, VlqCflowReturnReq, VlqEntryMarks, VlqPairLiveReq, VLQ_ENTRY_MARKS_EMPTY,
    };
    let mut sim = Sim::new();
    let vlq = sim.add(VirtualLoadQueueCL::<24, 1>::construct());

    let mut enq: Caller<VlqEnqAllocReq, VlqEnqAllocResp> = Caller::unbound();
    let mut mark: Caller<VlqMarkCommittedReq, ()> = Caller::unbound();
    let mut birth: Caller<VlqCflowBirthReq, ()> = Caller::unbound();
    let mut ret: Caller<VlqCflowReturnReq, ()> = Caller::unbound();
    let mut amo_std: Caller<VlqEntryRef, ()> = Caller::unbound();
    let mut pair_live: Caller<VlqPairLiveReq, ()> = Caller::unbound();
    let mut rd_marks: Caller<VlqEntryRef, VlqEntryMarks> = Caller::unbound();
    let mut rd_wb: Caller<usize, u64> = Caller::unbound();

    bind(&mut enq, &vlq, VirtualLoadQueueCL::<24, 1>::enq_alloc_ref());
    bind(&mut mark, &vlq, VirtualLoadQueueCL::<24, 1>::mark_committed_ref());
    bind(&mut birth, &vlq, VirtualLoadQueueCL::<24, 1>::cflow_live_birth_ref());
    bind(&mut ret, &vlq, VirtualLoadQueueCL::<24, 1>::cflow_live_return_ref());
    bind(&mut amo_std, &vlq, VirtualLoadQueueCL::<24, 1>::set_amo_std_done_ref());
    bind(&mut pair_live, &vlq, VirtualLoadQueueCL::<24, 1>::set_pair_live_ref());
    bind(&mut rd_marks, &vlq, VirtualLoadQueueCL::<24, 1>::entry_marks_ref());
    bind(&mut rd_wb, &vlq, VirtualLoadQueueCL::<24, 1>::ld_wb_pos_ref());

    let id_enq = sim.declare_external(&enq);
    let id_mark = sim.declare_external(&mark);
    let id_birth = sim.declare_external(&birth);
    let id_ret = sim.declare_external(&ret);
    let id_amo = sim.declare_external(&amo_std);
    let id_pl = sim.declare_external(&pair_live);
    let id_marks = sim.declare_external(&rd_marks);
    let id_wb = sim.declare_external(&rd_wb);
    sim.elaborate().expect("elaborate VLQ W50");

    let mut items = [VLQ_ENQ_ITEM_EMPTY; LOAD_INSERT_PORTS];
    items[0] = VlqEnqItem {
        tid: 0,
        rob_idx: 10,
        marks: VlqEntryMarks { sq_snap: 7, force_virt: true, ..VLQ_ENTRY_MARKS_EMPTY },
        ..VLQ_ENQ_ITEM_EMPTY
    };
    items[1] = VlqEnqItem { tid: 0, rob_idx: 11, isvec: true, ..VLQ_ENQ_ITEM_EMPTY };
    sim.tick_parts(&mut [(id_enq, &mut || {
        let r = enq.call(VlqEnqAllocReq { tid: 0, len: 2, items });
        assert!(r.accepted);
    })]);

    let mut m0 = VLQ_ENTRY_MARKS_EMPTY;
    sim.tick_parts(&mut [(id_marks, &mut || {
        m0 = rd_marks.call(VlqEntryRef { tid: 0, pos: 0 });
    })]);
    assert_eq!(m0.sq_snap, 7);
    assert!(m0.force_virt && m0.pair_live && !m0.amo_std_done);

    sim.tick_parts(&mut [(id_amo, &mut || {
        amo_std.call(VlqEntryRef { tid: 0, pos: 0 });
    })]);
    sim.tick_parts(&mut [(id_marks, &mut || {
        m0 = rd_marks.call(VlqEntryRef { tid: 0, pos: 0 });
    })]);
    assert!(m0.amo_std_done);
    sim.tick_parts(&mut [(id_pl, &mut || {
        pair_live.call(VlqPairLiveReq { tid: 0, pos: 0, pair_live: false });
    })]);
    sim.tick_parts(&mut [(id_marks, &mut || {
        m0 = rd_marks.call(VlqEntryRef { tid: 0, pos: 0 });
    })]);
    assert!(!m0.pair_live && !m0.amo_std_done);

    let mut marks = [VLQ_MARK_ITEM_EMPTY; 4];
    marks[0] = VlqMarkItem { tid: 0, pos: 0, rob_idx: 10, fault_echo_hold: true, debug_paddr: 0 };
    marks[1] = VlqMarkItem { tid: 0, pos: 1, rob_idx: 11, fault_echo_hold: true, debug_paddr: 0 };
    sim.tick_parts(&mut [
        (id_mark, &mut || { mark.call(VlqMarkCommittedReq { tid: 0, len: 2, marks }); }),
        (id_birth, &mut || {
            birth.call(VlqCflowBirthReq { tid: 0, pos: 0, count: 2, gen_done: true });
            birth.call(VlqCflowBirthReq { tid: 0, pos: 1, count: 0, gen_done: true });
        }),
    ]);

    let mut wb = 0u64;
    sim.tick_parts(&mut [(id_wb, &mut || { wb = rd_wb.call(0); })]);
    assert_eq!(wb, 0);

    sim.tick_parts(&mut [(id_ret, &mut || {
        ret.call(VlqCflowReturnReq { tid: 0, pos: 0, count: 1 });
    })]);
    sim.tick_parts(&mut [(id_wb, &mut || { wb = rd_wb.call(0); })]);
    assert_eq!(wb, 0);

    sim.tick_parts(&mut [(id_ret, &mut || {
        ret.call(VlqCflowReturnReq { tid: 0, pos: 0, count: 1 });
    })]);
    sim.tick();
    sim.tick_parts(&mut [(id_wb, &mut || { wb = rd_wb.call(0); })]);
    assert_eq!(wb, 2, "both W50a/W50b entry and zero-count close entry must dequeue");
}

#[test]
fn dev3_s2_vsq_marked_range_trap_vstart_floor_and_segment_head_grant() {
    use nova::cl::lsq_v2::vsq::{
        VsqChunkAuth, VsqChunkValidated, VsqMarkedRange, VsqSetValidatedReq,
        VSQ_CHUNK_AUTH_EMPTY, VSQ_MARKED_RANGE_EMPTY,
    };
    use nova::cl::types::FaultInfo;

    assert_eq!(vsq_pure::store_trap_vstart_floor(3, 0, 32), 3);
    assert_eq!(vsq_pure::store_trap_vstart_floor(3, 1, 32), 4);
    assert_eq!(vsq_pure::store_trap_vstart_floor(0, 2, 16), 16);

    let mut sim = Sim::new();
    let vsq = sim.add(VirtualStoreQueueCL::<32, 1>::construct());
    let sink = sim.add(VsqSinkCL::cl_new());

    bind(&mut vsq.borrow_mut().out_set_can_wb, &sink, VsqSinkCL::recv_can_wb_ref());
    bind(&mut vsq.borrow_mut().out_redirect_clean, &sink, VsqSinkCL::recv_redirect_ref());
    bind(&mut vsq.borrow_mut().out_free_notify, &sink, VsqSinkCL::recv_free_ref());
    bind(&mut vsq.borrow_mut().out_consumed_heads, &sink, VsqSinkCL::recv_consumed_ref());

    let mut enq: Caller<VsqEnqAllocReq, VsqEnqAllocResp> = Caller::unbound();
    let mut exec: Caller<VsqSetExecutedReq, ()> = Caller::unbound();
    let mut val: Caller<VsqSetValidatedReq, ()> = Caller::unbound();
    let mut rwalk: Caller<VsqRetireWalkReq, ()> = Caller::unbound();
    let mut cancel: Caller<VsqCancelAfterReq, ()> = Caller::unbound();
    let mut rd_mr: Caller<usize, VsqMarkedRange> = Caller::unbound();
    let mut rd_ca: Caller<usize, VsqChunkAuth> = Caller::unbound();
    let mut rd_rp: Caller<usize, u64> = Caller::unbound();

    bind(&mut enq, &vsq, VirtualStoreQueueCL::<32, 1>::enq_alloc_ref());
    bind(&mut exec, &vsq, VirtualStoreQueueCL::<32, 1>::set_executed_ref());
    bind(&mut val, &vsq, VirtualStoreQueueCL::<32, 1>::set_validated_ref());
    bind(&mut rwalk, &vsq, VirtualStoreQueueCL::<32, 1>::retire_walk_ref());
    bind(&mut cancel, &vsq, VirtualStoreQueueCL::<32, 1>::cancel_after_ref());
    bind(&mut rd_mr, &vsq, VirtualStoreQueueCL::<32, 1>::marked_range_ref());
    bind(&mut rd_ca, &vsq, VirtualStoreQueueCL::<32, 1>::chunk_auth_ref());
    bind(&mut rd_rp, &vsq, VirtualStoreQueueCL::<32, 1>::retire_pos_ptr_ref());

    let id_enq = sim.declare_external(&enq);
    let id_exec = sim.declare_external(&exec);
    let id_val = sim.declare_external(&val);
    let id_rw = sim.declare_external(&rwalk);
    let id_cancel = sim.declare_external(&cancel);
    let id_mr = sim.declare_external(&rd_mr);
    let id_ca = sim.declare_external(&rd_ca);
    let id_rp = sim.declare_external(&rd_rp);
    sim.elaborate().expect("elaborate VSQ DEV3-S2");

    // 4-field segment chunk (nf = 3, uop_idx 0..3, rob_idx 20..23) at pos 0..3.
    let mut items = [VSQ_ENQ_ITEM_EMPTY; STORE_INSERT_PORTS];
    for i in 0..2 {
        items[i] = VsqEnqItem {
            tid: 0, rob_idx: 20 + i as u32, uop_idx: i as u8, ns_ls_elem: 8, nf: 3, ..VSQ_ENQ_ITEM_EMPTY
        };
    }
    sim.tick_parts(&mut [(id_enq, &mut || {
        assert!(enq.call(VsqEnqAllocReq { tid: 0, len: 2, items }).accepted);
    })]);
    for i in 0..2 {
        items[i] = VsqEnqItem {
            tid: 0, rob_idx: 22 + i as u32, uop_idx: (2 + i) as u8, ns_ls_elem: 8, nf: 3, ..VSQ_ENQ_ITEM_EMPTY
        };
    }
    sim.tick_parts(&mut [(id_enq, &mut || {
        assert!(enq.call(VsqEnqAllocReq { tid: 0, len: 2, items }).accepted);
    })]);

    let mut ex_items = [VSQ_EXEC_ITEM_EMPTY; 5];
    ex_items[0] = VsqExecItem { tid: 0, pos: 0, uop_idx: 0, zero_participation: false, fault: VSQ_FAULT_NONE };
    ex_items[1] = VsqExecItem { tid: 0, pos: 1, uop_idx: 1, zero_participation: false, fault: VSQ_FAULT_NONE };
    sim.tick_parts(&mut [(id_exec, &mut || {
        exec.call(VsqSetExecutedReq { tid: 0, len: 2, items: ex_items });
    })]);

    // Unvalidated fields 2..3 must block head grant.
    sim.tick_parts(&mut [(id_rw, &mut || {
        rwalk.call(VsqRetireWalkReq {
            tid: 0,
            retire_ready_pos: 2,
            rob_head: 20,
            blocked_pos: 2,
            ..VSQ_RETIRE_WALK_EMPTY
        });
    })]);
    let mut rp = 0u64;
    let mut ca = VSQ_CHUNK_AUTH_EMPTY;
    sim.tick_parts(&mut [
        (id_rp, &mut || { rp = rd_rp.call(0); }),
        (id_ca, &mut || { ca = rd_ca.call(0); }),
    ]);
    assert_eq!(rp, 0, "unvalidated segment chunk must not head-grant");
    assert!(!ca.valid);

    // Probe-validate all 4 fields -> head grant authorizes chunk and grants prefix 0..2.
    sim.tick_parts(&mut [(id_val, &mut || {
        val.call(VsqSetValidatedReq {
            tid: 0,
            chunk: VsqChunkValidated { valid: true, base_pos: 0, count: 4, fault_mask: 0 },
            scalar_len: 0,
            scalar_pos: [0; 2],
            scalar_fault: [false; 2],
            fault_detail_valid: false,
            fault_pos: 0,
            fault_elem: 0,
            fault_info: FaultInfo::default(),
        });
    })]);
    sim.tick_parts(&mut [(id_rw, &mut || {
        rwalk.call(VsqRetireWalkReq {
            tid: 0,
            retire_ready_pos: 2,
            rob_head: 20,
            blocked_pos: 2,
            ..VSQ_RETIRE_WALK_EMPTY
        });
    })]);
    sim.tick_parts(&mut [
        (id_rp, &mut || { rp = rd_rp.call(0); }),
        (id_ca, &mut || { ca = rd_ca.call(0); }),
    ]);
    assert_eq!(rp, 2, "validated oversized segment chunk must head-grant resident prefix 0..2");
    assert!(ca.valid && ca.base_pos == 0 && ca.nf == 3, "chunk_auth must latch");

    // Cancel 2..4 -> state_marked_range latches [2, 4), retire_ptr jumps over it in O(1).
    sim.tick_parts(&mut [(id_cancel, &mut || {
        cancel.call(VsqCancelAfterReq { tid: 0, boundary_rob_idx: 22, vsq_snap: 2, include: true });
    })]);
    let mut mr = VSQ_MARKED_RANGE_EMPTY;
    sim.tick_parts(&mut [
        (id_mr, &mut || { mr = rd_mr.call(0); }),
        (id_rp, &mut || { rp = rd_rp.call(0); }),
    ]);
    assert!(mr.valid && mr.start_pos == 2 && mr.end_pos == 4);
    assert_eq!(rp, 4, "retire_ptr must jump over state_marked_range [2, 4)");
}
