//! Phase 2E standalone acceptance test for `TraceBuilderCL` (TraceCache §4, Rename §4):
//! - Repeated PC cannot substitute for ROB tag identity.
//! - Overlapping demand-miss candidate + same-cycle dual seal (`PendingBatch<(usize, usize), 2>`).
//! - Partial vector retirement (requires ALL micro-ops of split instruction to retire).
//! - Overflow drop without stalling (`perf_overflow_drops`).
//! - Mask failure cancels installation (`perf_mask_fail_cancels`).
//! - Line invalidation during installation wins and cancels candidate (`perf_inv_cancels`).

use nova::cl::trace_builder::TraceBuilderCL;
use nova::cl::types::pure::rob_tag_pack;
use nova::cl::types::{
    ICacheLineRef, ICacheMaskSetReq, ICacheMaskSetResp, TraceCaptureAccept,
    TraceCaptureRetire, TraceTemplate, FT_TOKEN_EMPTY, ICACHE_MASK_SET_REQ_EMPTY,
    TRACE_TEMPLATE_EMPTY,
};
use ratchet::Sim;

fn line_ref(set: u16, way: u8, gen: u8) -> ICacheLineRef {
    ICacheLineRef { valid: true, set, way, gen }
}

fn accept_uop(
    pc: u64,
    rob_tag: u16,
    is_first_uop: bool,
    is_last_uop: bool,
    lref: ICacheLineRef,
) -> TraceCaptureAccept {
    TraceCaptureAccept {
        valid: true,
        tid: 0,
        is_first_uop,
        is_last_uop,
        from_trace: false,
        rob_tag,
        orig_pc: pc,
        ft_token: FT_TOKEN_EMPTY,
        line_ref: lref,
        trace_ctx: Default::default(),
        template: TraceTemplate { inst: 0x0010_0093, is_32bit: true, ..TRACE_TEMPLATE_EMPTY },
    }
}

fn retire_uop(rob_tag: u16, is_last_uop: bool, fault: bool) -> TraceCaptureRetire {
    TraceCaptureRetire {
        valid: true,
        tid: 0,
        rob_tag,
        is_last_uop,
        success: !fault,
        fault,
        branch_taken: false,
        actual_target: 0,
    }
}

#[test]
fn trace_builder_rob_identity_overlap_dual_seal_vector_split_mask_fail_and_inv_race() {
    let mut sim = Sim::new();
    let bld = sim.add(TraceBuilderCL::<32, 1>::construct());
    sim.elaborate().unwrap();

    let lr0 = line_ref(1, 0, 1);
    let lr1 = line_ref(2, 0, 1);

    // 1. Primary candidate starts at 0x1000 (uop tag 1), then overlapping demand-miss
    //    candidate starts at 0x1004 (split 2-uop vector instruction: tags 2 and 3).
    bld.borrow_mut().capture_accept(accept_uop(0x1000, rob_tag_pack(0, 1), true, true, lr0));
    sim.tick();

    bld.borrow_mut().start_demand_miss_cand(0, 0x1004);
    sim.tick();
    bld.borrow_mut().capture_accept(accept_uop(0x1004, rob_tag_pack(0, 2), true, false, lr0));
    bld.borrow_mut().capture_accept(accept_uop(0x1004, rob_tag_pack(0, 3), false, true, lr0));
    // Same-cycle dual seal of both candidate 0 and overlapping candidate 1!
    bld.borrow_mut().seal_candidate(0, 0);
    bld.borrow_mut().seal_candidate(0, 1);
    sim.tick();
    assert!(bld.borrow().cands[0][0].sealed && bld.borrow().cands[0][1].sealed);

    // 2. Repeated PC with WRONG ROB tag must NOT retire slot 0!
    bld.borrow_mut().observe_retire(retire_uop(rob_tag_pack(0, 9), true, false));
    sim.tick();
    assert!(!bld.borrow().cands[0][0].awaiting_mask_ack);

    // 3. Retire tag 1 + first half of split vector (tag 2): still NOT ready until tag 3 retires!
    bld.borrow_mut().observe_retire(retire_uop(rob_tag_pack(0, 1), true, false));
    bld.borrow_mut().observe_retire(retire_uop(rob_tag_pack(0, 2), false, false));
    sim.tick();
    assert!(!bld.borrow().cands[0][0].awaiting_mask_ack);
    assert!(!bld.borrow().cands[0][1].awaiting_mask_ack);

    // 4. Retire second half of split vector (tag 3): BOTH candidates become awaiting_mask_ack!
    bld.borrow_mut().observe_retire(retire_uop(rob_tag_pack(0, 3), true, false));
    sim.tick();
    assert!(bld.borrow().cands[0][0].awaiting_mask_ack);
    assert!(bld.borrow().cands[0][1].awaiting_mask_ack);

    // 5. Candidate 0 publishes on accepted mask ack; candidate 1 is cancelled by mask failure!
    bld.borrow_mut().complete_mask_ack(0, 0, true);
    sim.tick();
    assert!(bld.borrow().last_published[0].valid);
    assert_eq!(bld.borrow().last_published[0].start_pc, 0x1000);
    assert_eq!(bld.borrow().perf_published.get(), 1);

    bld.borrow_mut().complete_mask_ack(0, 1, false);
    sim.tick();
    assert!(!bld.borrow().last_published[0].valid);
    assert_eq!(bld.borrow().perf_mask_fail_cancels.get(), 1);
    assert_eq!(bld.borrow().cap_count[0], 0, "capture ring reclaimed cleanly");

    // 6. Line invalidation wins over same-edge mask ack!
    bld.borrow_mut().capture_accept(accept_uop(0x2000, rob_tag_pack(0, 10), true, true, lr1));
    bld.borrow_mut().seal_candidate(0, 0);
    sim.tick();
    bld.borrow_mut().observe_retire(retire_uop(rob_tag_pack(0, 10), true, false));
    sim.tick();
    assert!(bld.borrow().cands[0][0].awaiting_mask_ack);
    bld.borrow_mut().invalidate_line(lr1);
    bld.borrow_mut().complete_mask_ack(0, 0, true);
    sim.tick();
    assert!(!bld.borrow().last_published[0].valid, "invalidation must win over mask ack");
    assert_eq!(bld.borrow().perf_inv_cancels.get(), 1);

    // 7. Capture overflow drops without stalling (2 candidates x 16 entries = 32, then 4 overflow drops).
    for batch in 0..4usize {
        for j in 0..4usize {
            let idx = batch * 4 + j;
            bld.borrow_mut().capture_accept(accept_uop(
                0x3000 + (idx as u64) * 4,
                rob_tag_pack(1, idx),
                true,
                true,
                lr0,
            ));
        }
        sim.tick();
    }
    bld.borrow_mut().start_demand_miss_cand(0, 0x3040);
    sim.tick();
    for batch in 4..9usize {
        for j in 0..4usize {
            let idx = batch * 4 + j;
            bld.borrow_mut().capture_accept(accept_uop(
                0x3000 + (idx as u64) * 4,
                rob_tag_pack(1, idx % 32),
                true,
                true,
                lr0,
            ));
        }
        sim.tick();
    }
    assert_eq!(bld.borrow().cap_count[0], 32);
    assert_eq!(bld.borrow().perf_overflow_drops.get(), 4);
}

#[test]
fn c13a_live_batched_capture_auto_seal_and_retire_publish() {
    use nova::cl::trace_builder::{
        TRACE_CAPTURE_ACCEPT_BATCH_EMPTY,
        TRACE_CAPTURE_RETIRE_BATCH_EMPTY,
    };
    use nova::cl::types::{TraceCaptureAccept, TraceCaptureRetire, TraceTemplate, FT_TOKEN_EMPTY, TRACE_TEMPLATE_EMPTY};

    let mut sim = Sim::new();
    let bld = sim.add_named("tb_live", TraceBuilderCL::<32, 1>::construct_live());
    sim.elaborate().expect("elaborate live TraceBuilderCL");

    let mut tpl_branch = TRACE_TEMPLATE_EMPTY;
    tpl_branch.inst = 0x0000_8067;
    tpl_branch.controls = 0x1; // control boundary triggers auto-seal

    let mut acc_batch = TRACE_CAPTURE_ACCEPT_BATCH_EMPTY;
    acc_batch.items[0] = TraceCaptureAccept {
        valid: true,
        tid: 0,
        is_first_uop: true,
        is_last_uop: true,
        from_trace: false,
        rob_tag: 10,
        orig_pc: 0x8000_1000,
        ft_token: FT_TOKEN_EMPTY,
        line_ref: line_ref(1, 0, 2),
        trace_ctx: Default::default(),
        template: TRACE_TEMPLATE_EMPTY,
    };
    acc_batch.items[1] = TraceCaptureAccept {
        valid: true,
        tid: 0,
        is_first_uop: true,
        is_last_uop: true,
        from_trace: false,
        rob_tag: 11,
        orig_pc: 0x8000_1004,
        ft_token: FT_TOKEN_EMPTY,
        line_ref: line_ref(1, 0, 2),
        trace_ctx: Default::default(),
        template: tpl_branch,
    };
    acc_batch.count = 2;

    bld.borrow_mut().capture_accept_batch(acc_batch);
    sim.tick();
    assert_eq!(bld.borrow().cap_count[0], 2);
    assert!(!bld.borrow().last_published[0].valid);

    let mut ret_batch = TRACE_CAPTURE_RETIRE_BATCH_EMPTY;
    ret_batch.items[0] = TraceCaptureRetire {
        valid: true,
        tid: 0,
        rob_tag: 10,
        is_last_uop: true,
        success: true,
        fault: false,
        branch_taken: false,
        actual_target: 0x8000_1004,
    };
    ret_batch.items[1] = TraceCaptureRetire {
        valid: true,
        tid: 0,
        rob_tag: 11,
        is_last_uop: true,
        success: true,
        fault: false,
        branch_taken: true,
        actual_target: 0x8000_2000,
    };
    ret_batch.count = 2;

    bld.borrow_mut().observe_retire_batch(ret_batch);
    sim.tick();
    let pub_ev = bld.borrow().last_published[0];
    assert!(pub_ev.valid, "live TraceBuilderCL must auto-publish sealed candidate on retirement");
    assert_eq!(pub_ev.start_pc, 0x8000_1000);
    assert_eq!(pub_ev.inst_count, 2);
    assert_eq!(bld.borrow().perf_published.get(), 1);
    let _ = TraceTemplate::default();
}

#[test]
fn c13b_live_builder_publishes_into_directory_and_buffer() {
    use nova::cl::trace_buffer::TraceBufferCL;
    use nova::cl::trace_builder::{
        TRACE_CAPTURE_ACCEPT_BATCH_EMPTY, TRACE_CAPTURE_RETIRE_BATCH_EMPTY,
    };
    use nova::cl::trace_directory::{
        TraceContextId, TraceDirectoryCL, TraceDualLookupReq, TraceLookupLaneReq,
    };
    use ratchet::bind;

    let mut sim = Sim::new();
    let mut bld_c = TraceBuilderCL::<32, 1>::construct_live();
    bld_c.enable_live_publish_ports();
    let bld = sim.add(bld_c);
    let dir = sim.add(TraceDirectoryCL::<128, 4, 4, 2>::construct());
    let buf = sim.add(TraceBufferCL::<128, 4, 1>::construct());
    {
        let mut bm = bld.borrow_mut();
        bind(&mut bm.dir_install[0], &dir, TraceDirectoryCL::<128, 4, 4, 2>::install_alloc_ref());
        bind(&mut bm.buf_install[0], &buf, TraceBufferCL::<128, 4, 1>::install_payload_ref());
    }
    sim.elaborate().unwrap();

    let mut tpl0 = TraceTemplate::default();
    tpl0.inst = 0x0010_0093;
    let mut tpl1 = TraceTemplate::default();
    tpl1.inst = 0x0000_8067;
    tpl1.controls = 0x1;

    let mut acc = TRACE_CAPTURE_ACCEPT_BATCH_EMPTY;
    acc.items[0] = TraceCaptureAccept {
        valid: true,
        tid: 0,
        rob_tag: 20,
        orig_pc: 0x8000_2000,
        ft_token: FT_TOKEN_EMPTY,
        line_ref: line_ref(3, 1, 4),
        trace_ctx: Default::default(),
        from_trace: false,
        is_first_uop: true,
        is_last_uop: true,
        template: tpl0,
    };
    acc.items[1] = TraceCaptureAccept {
        valid: true,
        tid: 0,
        rob_tag: 21,
        orig_pc: 0x8000_2004,
        ft_token: FT_TOKEN_EMPTY,
        line_ref: line_ref(3, 1, 4),
        trace_ctx: Default::default(),
        from_trace: false,
        is_first_uop: true,
        is_last_uop: true,
        template: tpl1,
    };
    acc.count = 2;
    bld.borrow_mut().capture_accept_batch(acc);
    sim.tick();

    let mut ret = TRACE_CAPTURE_RETIRE_BATCH_EMPTY;
    ret.items[0] = TraceCaptureRetire {
        valid: true,
        tid: 0,
        rob_tag: 20,
        is_last_uop: true,
        success: true,
        fault: false,
        branch_taken: false,
        actual_target: 0x8000_2004,
    };
    ret.items[1] = TraceCaptureRetire {
        valid: true,
        tid: 0,
        rob_tag: 21,
        is_last_uop: true,
        success: true,
        fault: false,
        branch_taken: true,
        actual_target: 0x8000_2100,
    };
    ret.count = 2;
    bld.borrow_mut().observe_retire_batch(ret);
    sim.tick(); // commits publication into state_pub_dir/state_pub_buf
    sim.tick(); // up_publish fires -> TraceDirectoryCL::install_alloc + TraceBufferCL::install_payload

    assert_eq!(dir.borrow().perf_installs.get(), 1);
    let lk = dir.borrow_mut().lookup_dual(TraceDualLookupReq {
        lanes: [
            TraceLookupLaneReq {
                valid: true,
                tid: 0,
                start_pc: 0x8000_2000,
                ctx: TraceContextId::default(),
                ft_token: FT_TOKEN_EMPTY,
                known_ft_count: 1,
                known_successors: [0; 4],
            },
            TraceLookupLaneReq::default(),
        ],
    });
    assert!(lk.lanes[0].hit, "published trace must hit in TraceDirectoryCL");
    let eidx = lk.lanes[0].entry_idx as usize;
    assert_eq!(buf.borrow().payload[eidx].banks[0].count, 2);
    assert_eq!(buf.borrow().payload[eidx].version, lk.lanes[0].version);
}


#[test]
fn finding1_empty_line_ref_publish_refused() {
    use nova::cl::trace_buffer::TraceBufferCL;
    use nova::cl::trace_builder::{
        TRACE_CAPTURE_ACCEPT_BATCH_EMPTY, TRACE_CAPTURE_RETIRE_BATCH_EMPTY,
    };
    use nova::cl::trace_directory::TraceDirectoryCL;
    use nova::cl::types::ICACHE_LINE_REF_EMPTY;
    use ratchet::bind;

    let mut sim = Sim::new();
    let mut bld_c = TraceBuilderCL::<32, 1>::construct_live();
    bld_c.enable_live_publish_ports();
    let bld = sim.add(bld_c);
    let dir = sim.add(TraceDirectoryCL::<128, 4, 4, 2>::construct());
    let buf = sim.add(TraceBufferCL::<128, 4, 1>::construct());
    {
        let mut bm = bld.borrow_mut();
        bind(&mut bm.dir_install[0], &dir, TraceDirectoryCL::<128, 4, 4, 2>::install_alloc_ref());
        bind(&mut bm.buf_install[0], &buf, TraceBufferCL::<128, 4, 1>::install_payload_ref());
    }
    sim.elaborate().unwrap();

    let mut tpl_branch = TRACE_TEMPLATE_EMPTY;
    tpl_branch.inst = 0x0000_8067;
    tpl_branch.controls = 0x1;

    // Candidate whose second slot has no live line reference: even
    // with the first slot valid, publication must be refused.
    let mut acc = TRACE_CAPTURE_ACCEPT_BATCH_EMPTY;
    acc.items[0] = accept_uop(0x8000_4000, 30, true, true, line_ref(1, 0, 2));
    acc.items[1] = accept_uop(0x8000_4004, 31, true, true, ICACHE_LINE_REF_EMPTY);
    acc.items[1].template = tpl_branch;
    acc.count = 2;
    bld.borrow_mut().capture_accept_batch(acc);
    sim.tick();
    let mut ret = TRACE_CAPTURE_RETIRE_BATCH_EMPTY;
    ret.items[0] = retire_uop(30, true, false);
    ret.items[1] = retire_uop(31, true, false);
    ret.count = 2;
    bld.borrow_mut().observe_retire_batch(ret);
    for _ in 0..3 {
        sim.tick();
    }
    assert_eq!(bld.borrow().perf_published.get(), 0, "empty-ref candidate must never publish");
    assert!(!bld.borrow().last_published[0].valid);
    assert_eq!(dir.borrow().perf_installs.get(), 0, "empty-ref candidate must not install");
    assert_eq!(bld.borrow().cap_count[0], 0, "refused candidate must reclaim capture slots");
    assert!(!bld.borrow().cands[0][0].valid, "refused candidate must not wedge the builder");

    // A following all-valid candidate still publishes.
    let mut acc = TRACE_CAPTURE_ACCEPT_BATCH_EMPTY;
    acc.items[0] = accept_uop(0x8000_5000, 32, true, true, line_ref(2, 1, 3));
    acc.items[1] = accept_uop(0x8000_5004, 33, true, true, line_ref(2, 1, 3));
    acc.items[1].template = tpl_branch;
    acc.count = 2;
    bld.borrow_mut().capture_accept_batch(acc);
    sim.tick();
    let mut ret = TRACE_CAPTURE_RETIRE_BATCH_EMPTY;
    ret.items[0] = retire_uop(32, true, false);
    ret.items[1] = retire_uop(33, true, false);
    ret.count = 2;
    bld.borrow_mut().observe_retire_batch(ret);
    sim.tick();
    assert_eq!(bld.borrow().perf_published.get(), 1);
    assert_eq!(bld.borrow().last_published[0].line_ref0, line_ref(2, 1, 3));
    for _ in 0..2 {
        sim.tick();
    }
    assert_eq!(dir.borrow().perf_installs.get(), 1);
}

// ---- Finding 2: builder sends mask-set before publication ----

#[ratchet::cl_component]
struct MaskFake {
    #[state(default = [ICACHE_MASK_SET_REQ_EMPTY; 8])]
    pub items: [ICacheMaskSetReq; 8],
    #[state(default = 0)]
    pub len: usize,
    #[state(default = 99)]
    pub accept_limit: usize,
    #[state(default = true)]
    pub ready: bool,
    #[pending]
    pub in_q: ratchet::PendingBatch<ICacheMaskSetReq, 8>,
}
impl MaskFake {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[ratchet::cl_impl]
impl MaskFake {
    #[callee(rdy = self.ready)]
    pub fn set_mask(
        &mut self,
        req: ICacheMaskSetReq,
    ) -> ICacheMaskSetResp {
        let accepted = req.valid
            && req.line_ref.valid
            && self.len + self.in_q.len() < self.accept_limit;
        self.in_q.push(req);
        ICacheMaskSetResp { valid: true, accepted }
    }
    #[commit]
    pub fn commit(&mut self) {
        for r in self.in_q.drain() {
            if self.len < 8 {
                self.items[self.len] = r;
                self.len += 1;
            }
        }
    }
}

#[ratchet::cl_component]
struct DirInstallSink {
    #[state(default = 0)]
    pub len: usize,
    #[state(default = true)]
    pub accept: bool,
    #[pending]
    pub in_q: ratchet::PendingBatch<nova::cl::trace_directory::TraceDirInstallReq, 4>,
}
impl DirInstallSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[ratchet::cl_impl]
impl DirInstallSink {
    #[callee(rdy = self.accept)]
    pub fn install(
        &mut self,
        req: nova::cl::trace_directory::TraceDirInstallReq,
    ) -> (usize, u8) {
        self.in_q.push(req);
        (0, 1)
    }
    #[commit]
    pub fn commit(&mut self) {
        for _ in self.in_q.drain() {
            self.len += 1;
        }
    }
}

#[ratchet::cl_component]
struct BufInstallSink {
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub in_q: ratchet::PendingBatch<
        nova::cl::trace_buffer::PayloadInstallReq<{ nova::cl::params::RENAME_WIDTH }>,
        4,
    >,
}
impl BufInstallSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[ratchet::cl_impl]
impl BufInstallSink {
    #[callee]
    pub fn install(
        &mut self,
        req: nova::cl::trace_buffer::PayloadInstallReq<{ nova::cl::params::RENAME_WIDTH }>,
    ) {
        self.in_q.push(req);
    }
    #[commit]
    pub fn commit(&mut self) {
        for _ in self.in_q.drain() {
            self.len += 1;
        }
    }
}

fn finding2_builder_setup(
    accept_limit: usize,
) -> (
    Sim,
    ratchet::CompHandle<TraceBuilderCL<32, 1>>,
    ratchet::CompHandle<MaskFake>,
    ratchet::CompHandle<DirInstallSink>,
    ratchet::CompHandle<BufInstallSink>,
) {
    use ratchet::bind;
    let mut sim = Sim::new();
    let mut bld_c = TraceBuilderCL::<32, 1>::construct_live();
    bld_c.enable_live_publish_ports();
    bld_c.enable_icache_mask_port();
    let bld = sim.add(bld_c);
    let mask = sim.add(MaskFake::construct());
    mask.borrow_mut().accept_limit = accept_limit;
    let dir = sim.add(DirInstallSink::construct());
    let buf = sim.add(BufInstallSink::construct());
    {
        let mut bm = bld.borrow_mut();
        bind(&mut bm.dir_install[0], &dir, DirInstallSink::install_ref());
        bind(&mut bm.buf_install[0], &buf, BufInstallSink::install_ref());
        bind(&mut bm.icache_mask_set[0], &mask, MaskFake::set_mask_ref());
    }
    sim.elaborate().unwrap();
    (sim, bld, mask, dir, buf)
}

fn finding2_capture_two_lines(
    sim: &mut Sim,
    bld: &ratchet::CompHandle<TraceBuilderCL<32, 1>>,
) {
    use nova::cl::trace_builder::{
        TRACE_CAPTURE_ACCEPT_BATCH_EMPTY, TRACE_CAPTURE_RETIRE_BATCH_EMPTY,
    };
    let mut tpl_branch = TRACE_TEMPLATE_EMPTY;
    tpl_branch.inst = 0x0000_8067;
    tpl_branch.controls = 0x1;
    let mut acc = TRACE_CAPTURE_ACCEPT_BATCH_EMPTY;
    // Start in window 1 at granule 1 of its line; second slot is a
    // different source line, window 0 granule 2.
    acc.items[0] = accept_uop(0x8000_2022, 40, true, true, line_ref(3, 1, 4));
    acc.items[1] = accept_uop(0x8000_2104, 41, true, true, line_ref(4, 0, 7));
    acc.items[1].template = tpl_branch;
    acc.count = 2;
    bld.borrow_mut().capture_accept_batch(acc);
    sim.tick();
    let mut ret = TRACE_CAPTURE_RETIRE_BATCH_EMPTY;
    ret.items[0] = retire_uop(40, true, false);
    ret.items[1] = retire_uop(41, true, false);
    ret.count = 2;
    bld.borrow_mut().observe_retire_batch(ret);
}

#[test]
fn finding2_builder_mask_set_before_publish_and_failure_cancels() {
    // Both source references accepted: mask-set for the starting
    // window/granule first, then the second source line, and only
    // then publication.
    let (mut sim, bld, mask, dir, buf) = finding2_builder_setup(99);
    finding2_capture_two_lines(&mut sim, &bld);
    for _ in 0..8 {
        sim.tick();
    }
    assert_eq!(mask.borrow().len, 2, "one mask-set per distinct source window");
    let m0 = mask.borrow().items[0];
    assert_eq!(m0.line_ref, line_ref(3, 1, 4), "starting reference first");
    assert_eq!((m0.window_half, m0.granule), (1, 1));
    let m1 = mask.borrow().items[1];
    assert_eq!(m1.line_ref, line_ref(4, 0, 7), "every source reference checked");
    assert_eq!((m1.window_half, m1.granule), (0, 2));
    assert_eq!(dir.borrow().len, 1, "publication after mask update");
    assert_eq!(buf.borrow().len, 1);
    assert_eq!(bld.borrow().perf_published.get(), 1);

    // Second source reference fails: installation cancels, no
    // publication, capture slots reclaimed.
    let (mut sim, bld, mask, dir, _buf) = finding2_builder_setup(1);
    finding2_capture_two_lines(&mut sim, &bld);
    for _ in 0..8 {
        sim.tick();
    }
    assert_eq!(mask.borrow().len, 2);
    assert_eq!(dir.borrow().len, 0, "mask failure cancels installation");
    assert_eq!(bld.borrow().perf_published.get(), 0);
    assert_eq!(bld.borrow().perf_mask_fail_cancels.get(), 1);
    assert_eq!(bld.borrow().cap_count[0], 0);
}

#[test]
fn finding2_builder_revoke_cancels_inflight_and_staged_publish() {
    // Revocation while the mask-set is still in flight (ICache
    // port not ready) cancels the candidate; releasing the port
    // afterwards publishes nothing.
    let (mut sim, bld, mask, dir, _buf) = finding2_builder_setup(99);
    mask.borrow_mut().ready = false;
    finding2_capture_two_lines(&mut sim, &bld);
    sim.tick();
    assert!(bld.borrow().cands[0][0].awaiting_mask_ack);
    bld.borrow_mut().invalidate_line(line_ref(3, 1, 4));
    sim.tick();
    assert!(!bld.borrow().cands[0][0].valid, "revoke cancels in-flight candidate");
    mask.borrow_mut().ready = true;
    for _ in 0..6 {
        sim.tick();
    }
    assert_eq!(dir.borrow().len, 0);
    assert_eq!(bld.borrow().perf_published.get(), 0);

    // Revocation after mask acceptance but before the staged
    // publication sends (directory held) cancels the staged
    // publication; invalidation wins on the publication edge.
    let (mut sim, bld, _mask, dir, _buf) = finding2_builder_setup(99);
    dir.borrow_mut().accept = false;
    finding2_capture_two_lines(&mut sim, &bld);
    for _ in 0..6 {
        sim.tick();
    }
    assert_eq!(dir.borrow().len, 0, "publication staged behind held directory");
    bld.borrow_mut().invalidate_line(line_ref(4, 0, 7));
    sim.tick();
    dir.borrow_mut().accept = true;
    for _ in 0..4 {
        sim.tick();
    }
    assert_eq!(dir.borrow().len, 0, "revoke cancels staged publication");
}
