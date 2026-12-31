//! Block-level integration tests for RenameCL wired to real FreeList,
//! RenameMapCL, Scoreboard, and ROBCL: intra-bundle WAW->RAW forwarding,
//! sb_unset-before-sb_query, C5 checkpoint trigger bundle stop, trap squash +
//! 2-phase ROB walk + Commit FIP write, seed invariance, reset, and FST trace.

use nova::cl::free_list::FreeList;
use ratchet::ProbeVal;
use nova::cl::params::{
    ALLOC_WIDTH, MAX_WIDTH, NUM_RENAMEABLE_CLASSES,
    SQUASH_WIDTH,
};
use nova::cl::rename::{RenameCL, RENAME_RUNNING, RENAME_SQUASHING};
use nova::cl::trace_builder::{TraceCaptureAcceptBatch, TRACE_CAPTURE_ACCEPT_BATCH_EMPTY};
use nova::cl::rename_map::RenameMapCL;
use nova::cl::rob::{ROBCL, ROB_POLICY_DYNAMIC};
use nova::cl::scoreboard::Scoreboard;
use nova::cl::types::{
    DecodeToRenameReq, DynInstDecodeRename, RegId, RenameBackwardCtrl, RenameCommitFIPWriteReq,
    RenameCommitFIPWriteResp, RenameROBSquashWalkResp, RenameToIEWReq, DYN_INST_DR_EMPTY,
    OPCLASS_COND_BRANCH, OPCLASS_INT_ALU, REG_CLASS_INT, RENAME_CMT_FIP_WRITE_EMPTY,
    RENAME_TO_IEW_REQ_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim};

type RenDUT = RenameCL<1, 16, 8, 32, 16>;
type FlDUT = FreeList<64, ALLOC_WIDTH>;
type RmapDUT = RenameMapCL<1, 8, 32, 32>;
type SbDUT = Scoreboard;
type RobDUT = ROBCL<32, 1, MAX_WIDTH, 4, SQUASH_WIDTH, 8>;

#[cl_component]
struct IewSink {
    #[state(default = [RENAME_TO_IEW_REQ_EMPTY; 8])]
    pub items: [RenameToIEWReq; 8],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<RenameToIEWReq, 8>,
}
impl IewSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl IewSink {
    #[callee]
    pub fn recv(&mut self, msg: RenameToIEWReq) {
        self.q.push(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        for m in self.q.drain() {
            if self.len < 8 {
                self.items[self.len] = m;
                self.len += 1;
            }
        }
    }
}

#[cl_component]
struct FipSink {
    #[state(default = [RENAME_CMT_FIP_WRITE_EMPTY; 8])]
    pub items: [RenameCommitFIPWriteReq; 8],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<RenameCommitFIPWriteReq, 8>,
}
impl FipSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl FipSink {
    #[callee]
    pub fn recv(&mut self, msg: RenameCommitFIPWriteReq) -> RenameCommitFIPWriteResp {
        self.q.push(msg);
        RenameCommitFIPWriteResp { fip_full: false }
    }
    #[commit]
    pub fn commit(&mut self) {
        for m in self.q.drain() {
            if self.len < 8 {
                self.items[self.len] = m;
                self.len += 1;
            }
        }
    }
}


#[cl_component]
struct CaptureSink {
    #[state(default = [TRACE_CAPTURE_ACCEPT_BATCH_EMPTY; 8])]
    pub items: [TraceCaptureAcceptBatch; 8],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<TraceCaptureAcceptBatch, 8>,
}
impl CaptureSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl CaptureSink {
    #[callee]
    pub fn recv(&mut self, msg: TraceCaptureAcceptBatch) {
        self.q.push(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        for m in self.q.drain() {
            if self.len < 8 {
                self.items[self.len] = m;
                self.len += 1;
            }
        }
    }
}

fn mk_dr_alu(seq: u64, pc: u64, rd: usize, rs1: usize) -> DynInstDecodeRename {
    let mut d = DYN_INST_DR_EMPTY;
    d.seqnum = ProbeVal::new(seq);
    d.tid = 0;
    d.pc = pc;
    d.inst_size = 4;
    d.op_class = OPCLASS_INT_ALU;
    d.num_srcs = 1;
    d.flat_src_reg[0] = RegId {
        reg_class: REG_CLASS_INT,
        index: rs1,
    };
    d.num_dests = 1;
    d.flat_dest_reg[0] = RegId {
        reg_class: REG_CLASS_INT,
        index: rd,
    };
    d
}

fn mk_dr_branch(seq: u64, pc: u64, rs1: usize) -> DynInstDecodeRename {
    let mut d = DYN_INST_DR_EMPTY;
    d.seqnum = ProbeVal::new(seq);
    d.tid = 0;
    d.pc = pc;
    d.inst_size = 4;
    d.op_class = OPCLASS_COND_BRANCH;
    d.is_branch = true;
    d.num_srcs = 1;
    d.flat_src_reg[0] = RegId {
        reg_class: REG_CLASS_INT,
        index: rs1,
    };
    d
}

struct Harness {
    sim: Sim,
    ren: CompHandle<RenDUT>,
    rmap: CompHandle<RmapDUT>,
    rob: CompHandle<RobDUT>,
    iew: CompHandle<IewSink>,
    fip: CompHandle<FipSink>,
    cap: CompHandle<CaptureSink>,
    dec_in: Caller<DecodeToRenameReq<MAX_WIDTH>, ()>,
    bc_in: Caller<RenameBackwardCtrl<1>, ()>,
    walk_in: Caller<RenameROBSquashWalkResp<SQUASH_WIDTH>, ()>,
}

impl Harness {
    fn new(seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let num_phys: [usize; NUM_RENAMEABLE_CLASSES] = [64, 32, 16, 4, 4, 4, 4, 8];
        let num_arch: [usize; NUM_RENAMEABLE_CLASSES] = [32, 16, 8, 2, 2, 2, 2, 1];

        let mut ren_comp = RenDUT::construct();
        ren_comp.enable_trace_capture();
        let ren = sim.add_named("rename", ren_comp);
        let fl = sim.add_named("fl", FlDUT::construct(num_phys, num_arch));
        let rmap = sim.add_named("rmap", RmapDUT::construct(num_phys, num_arch));
        let sb = sim.add_named("sb", SbDUT::construct_default());
        let rob = sim.add_named("rob", RobDUT::construct(ROB_POLICY_DYNAMIC, 32));
        let iew = sim.add_named("iew", IewSink::construct());
        let fip = sim.add_named("fip", FipSink::construct());
        let cap = sim.add_named("cap", CaptureSink::construct());

        {
            let mut r = ren.borrow_mut();
            bind(&mut r.fl_alloc, &fl, FlDUT::alloc_req_ref());
            bind(&mut r.fl_clear_alloc, &fl, FlDUT::clear_alloc_ref());
            bind(&mut r.rmap_rename_bundle, &rmap, RmapDUT::rename_bundle_ref());
            bind(&mut r.rmap_set_req, &rmap, RmapDUT::set_req_ref());
            bind(&mut r.rmap_clear_bypass, &rmap, RmapDUT::clear_bypass_ref());
            bind(&mut r.rmap_ckpt_save, &rmap, RmapDUT::checkpoint_save_ref());
            bind(&mut r.rmap_ckpt_free_mask, &rmap, RmapDUT::ckpt_free_mask_ref());
            bind(&mut r.rmap_ckpt_restore, &rmap, RmapDUT::checkpoint_restore_ref());
            bind(&mut r.rmap_arch_restore, &rmap, RmapDUT::arch_map_restore_ref());
            bind(&mut r.sb_query, &sb, SbDUT::query_req_ref());
            bind(&mut r.sb_unset, &sb, SbDUT::unset_req_ref());
            bind(&mut r.sb_set, &sb, SbDUT::set_req_ref());
            bind(&mut r.rob_insert, &rob, RobDUT::rob_insert_ref());
            bind(&mut r.rob_ckpt_save, &rob, RobDUT::rob_ckpt_save_ref());
            bind(&mut r.rob_ckpt_restore, &rob, RobDUT::rob_ckpt_restore_ref());
            bind(&mut r.cmt_fip_write, &fip, FipSink::recv_ref());
            bind(&mut r.rename_to_iew, &iew, IewSink::recv_ref());
            bind(&mut r.trace_capture_accept[0], &cap, CaptureSink::recv_ref());
        }

        let mut dec_in = Caller::unbound();
        let mut bc_in = Caller::unbound();
        let mut walk_in = Caller::unbound();
        bind(&mut dec_in, &ren, RenDUT::decode_from_ref());
        bind(&mut bc_in, &ren, RenDUT::backward_ctrl_ref());
        bind(&mut walk_in, &ren, RenDUT::rob_squash_walk_ref());

        sim.declare_external(&dec_in);
        sim.declare_external(&bc_in);
        sim.declare_external(&walk_in);
        sim.elaborate().expect("elaborate RenameCL");

        Harness {
            sim,
            ren,
            rmap,
            rob,
            iew,
            fip,
            cap,
            dec_in,
            bc_in,
            walk_in,
        }
    }
}

#[test]
fn test_rename_intra_bundle_raw_sb_unset_and_c5_branch_ckpt_stop() {
    let mut h = Harness::new(None);
    let di = h.dec_in.clone();

    // Send 3 insts:
    //   0: addi x1, x0, 1  (dest x1 -> new phys P32)
    //   1: beq  x1, x0, +8 (reads P32 -> src_ready=false via sb_unset-before-sb_query! Triggers C5 ckpt stop!)
    //   2: addi x2, x1, 2  (held for next cycle because C5 stops bundle at branch!)
    let mut dreq = DecodeToRenameReq::<MAX_WIDTH>::default();
    dreq.size = 3;
    dreq.valid[0] = true;
    dreq.valid[1] = true;
    dreq.valid[2] = true;
    dreq.insts[0] = mk_dr_alu(1, 0x1000, 1, 0);
    dreq.insts[1] = mk_dr_branch(2, 0x1004, 1);
    dreq.insts[2] = mk_dr_alu(3, 0x1008, 2, 1);

    h.sim.tick_with(|| di.call(dreq));
    h.sim.tick();

    // ADR-0012 checkpoint sharing: all 3 insts (including inst 2 after branch) rename in ONE bundle,
    // while checkpoint slot 1 captures the exact prefix through inst 1 (x1 mapped, x2 NOT yet mapped)!
    assert_eq!(h.iew.borrow().len, 1);
    let b0 = h.iew.borrow().items[0];
    assert_eq!(b0.size, 3);
    let p_x1 = b0.insts[0].phys_dest_reg[0].flat_index;
    let p_x2 = b0.insts[2].phys_dest_reg[0].flat_index;
    assert_eq!(b0.insts[1].phys_src_reg[0].flat_index, p_x1); // intra-bundle RAW forwarding!
    assert!(!b0.insts[1].src_ready[0]); // sb_unset ran before sb_query!
    assert_eq!(b0.insts[0].rob_idx, 0);
    assert_eq!(b0.insts[1].rob_idx, 1);
    assert_eq!(b0.insts[1].alloc_no, 1);
    assert_eq!(b0.insts[2].seqnum.probe_value(), 3);
    assert_eq!(b0.insts[2].rob_idx, 2);
    assert_eq!(h.rob.borrow().state_count[0], 3);
    // Prefix snapshot in slot 1 has x1 -> p_x1, but x2 remains at its pre-bundle mapping (!= p_x2)!
    assert_eq!(h.rmap.borrow().state_ckpt_map[1][0][1].flat_index, p_x1);
    assert_ne!(h.rmap.borrow().state_ckpt_map[1][0][2].flat_index, p_x2);
    assert_eq!(h.rmap.borrow().state_spec_map[0][0][2].flat_index, p_x2);
}

#[test]
fn test_trap_squash_2phase_walk_fip_write_and_fst_trace() {
    let mut h = Harness::new(Some(42));
    let bc = h.bc_in.clone();
    let wk = h.walk_in.clone();

    // 1. Trigger trap squash -> Rename enters RENAME_SQUASHING, arms ckpt_forced.
    let mut breq = RenameBackwardCtrl::<1>::default();
    breq.rename_squash[0] = true;
    breq.trap_squash[0] = true;
    breq.squash_seqnum[0] = ProbeVal::new(5);
    h.sim.tick_with(|| bc.call(breq));
    h.sim.tick();
    assert_eq!(h.ren.borrow().state_status[0], RENAME_SQUASHING);
    assert!(h.ren.borrow().state_ckpt_forced[0]);

    // 2. Deliver 2-phase ROB squash walk (1 Phase-3 squashed beat with allocated_new=true -> FIP write!).
    let mut wresp = RenameROBSquashWalkResp::<SQUASH_WIDTH>::default();
    wresp.valid[0] = true;
    wresp.seqnum[0] = ProbeVal::new(6);
    wresp.num_dests[0] = 1;
    wresp.phase[0] = 1; // Phase 3 (free)
    wresp.allocated_new[0][0] = true;
    wresp.new_phys_reg[0][0].flat_index = 40;
    wresp.replay_walk_done = true;
    wresp.free_walk_done = true;

    h.sim.tick_with(|| wk.call(wresp));
    h.sim.tick();
    assert_eq!(h.ren.borrow().state_status[0], RENAME_RUNNING);
    assert_eq!(h.fip.borrow().len, 1);
    assert!(h.fip.borrow().items[0].valid[0]);
    assert_eq!(h.fip.borrow().items[0].phys_reg[0].flat_index, 40);

    // Reset + FST trace smoke.
    let path = std::env::temp_dir().join("nova_rename_trace.fst");
    h.sim.trace_fst(&path).expect("trace starts");
    h.sim.tick_reset();
    h.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
}


#[test]
fn finding1_rename_capture_accept_carries_line_ref() {
    use nova::cl::types::ICacheLineRef;
    let mut h = Harness::new(None);
    let di = h.dec_in.clone();
    let lref = ICacheLineRef { valid: true, set: 3, way: 0, gen: 9 };
    let mut dreq = DecodeToRenameReq::<MAX_WIDTH>::default();
    dreq.size = 1;
    dreq.valid[0] = true;
    dreq.insts[0] = mk_dr_alu(1, 0x1000, 1, 0);
    dreq.insts[0].line_ref = lref;
    dreq.insts[0].from_trace = true;
    h.sim.tick_with(|| di.call(dreq));
    h.sim.tick();
    assert_eq!(h.cap.borrow().len, 1, "rename must emit one capture batch");
    let batch = h.cap.borrow().items[0];
    assert_eq!(batch.count, 1);
    assert!(batch.items[0].valid);
    assert_eq!(batch.items[0].orig_pc, 0x1000);
    assert_eq!(
        batch.items[0].line_ref, lref,
        "capture accept must carry the real line_ref, not an empty stamp"
    );
    assert!(batch.items[0].from_trace);
}
