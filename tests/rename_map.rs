//! Block-level tests for RenameMapCL wired to a real FreeList,
//! converted from `o3-block-tests/Rename/test_rename_map_cl.py`.

use nova::cl::free_list::FreeList;
use ratchet::ProbeVal;
use nova::cl::params::{ALLOC_WIDTH, NUM_RENAMEABLE_CLASSES};
use nova::cl::rename_map::{pure as rmap_pure, RenameMapCL};
use nova::cl::types::{
    CommitRenameMapReq, CommitRenameMapResp, PhysRegId, RegId, RenameFreeListReq, RenameFreeListResp, RenameMapArchRestoreReq,
    RenameMapCheckpointRestoreReq, RenameMapCheckpointRestoreResp, RenameMapCheckpointSaveReq,
    RenameMapLookupReq, RenameMapLookupResp, RenameMapRenameReq, RenameMapRenameResp,
    RenameMapSetReq, RenameMapSetResp, COMMIT_RMAP_REQ_EMPTY, REG_CLASS_FFLAGS, REG_CLASS_MISC,
    RMAP_LOOKUP_REQ_EMPTY, RMAP_RENAME_REQ_EMPTY, RMAP_SET_REQ_EMPTY,
};
use ratchet::{bind, Caller, CompHandle, Sim};

const TEST_PHYS: [usize; NUM_RENAMEABLE_CLASSES] = [16, 16, 8, 8, 4, 2, 0, 8];
const TEST_ARCH: [usize; NUM_RENAMEABLE_CLASSES] = [8, 8, 4, 4, 2, 1, 0, 1];

type RM = RenameMapCL<1, 8, 8, 32>;
type FL = FreeList<16, ALLOC_WIDTH>;

struct Harness {
    sim: Sim,
    rmap: CompHandle<RM>,
    fl: CompHandle<FL>,
    rename_bundle: Caller<
        (RenameMapLookupReq, RenameMapRenameReq, RenameFreeListResp<ALLOC_WIDTH>, usize),
        (RenameMapLookupResp, RenameMapRenameResp),
    >,
    fl_alloc: Caller<RenameFreeListReq<ALLOC_WIDTH>, RenameFreeListResp<ALLOC_WIDTH>>,
    fl_clear_alloc: Caller<(), ()>,
    set_req: Caller<(RenameMapSetReq, usize), RenameMapSetResp>,
    commit_set_req: Caller<(CommitRenameMapReq, usize), CommitRenameMapResp>,
    ckpt_save: Caller<RenameMapCheckpointSaveReq, ()>,
    ckpt_restore: Caller<RenameMapCheckpointRestoreReq, RenameMapCheckpointRestoreResp>,
    arch_restore: Caller<RenameMapArchRestoreReq, ()>,
    clear_bypass: Caller<(), ()>,
    fflags_arch_read: Caller<usize, usize>,
    fl_count: Caller<usize, usize>,
}

impl Harness {
    fn new(seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let rmap = sim.add_named("rmap", RM::construct(TEST_PHYS, TEST_ARCH));
        let fl = sim.add_named("fl", FL::construct(TEST_PHYS, TEST_ARCH));

        let mut rename_bundle = Caller::unbound();
        let mut fl_alloc = Caller::unbound();
        let mut fl_clear_alloc = Caller::unbound();
        let mut set_req = Caller::unbound();
        let mut commit_set_req = Caller::unbound();
        let mut ckpt_save = Caller::unbound();
        let mut ckpt_restore = Caller::unbound();
        let mut arch_restore = Caller::unbound();
        let mut clear_bypass = Caller::unbound();
        let mut fflags_arch_read = Caller::unbound();
        let mut fl_count = Caller::unbound();

        bind(&mut rename_bundle, &rmap, RM::rename_bundle_ref());
        bind(&mut fl_alloc, &fl, FL::alloc_req_ref());
        bind(&mut fl_clear_alloc, &fl, FL::clear_alloc_ref());
        bind(&mut set_req, &rmap, RM::set_req_ref());
        bind(&mut commit_set_req, &rmap, RM::commit_set_req_ref());
        bind(&mut ckpt_save, &rmap, RM::checkpoint_save_ref());
        bind(&mut ckpt_restore, &rmap, RM::checkpoint_restore_ref());
        bind(&mut arch_restore, &rmap, RM::arch_map_restore_ref());
        bind(&mut clear_bypass, &rmap, RM::clear_bypass_ref());
        bind(&mut fflags_arch_read, &rmap, RM::fflags_arch_read_ref());
        bind(&mut fl_count, &fl, FL::get_count_ref());

        sim.declare_external(&rename_bundle);
        sim.declare_external(&fl_alloc);
        sim.declare_external(&fl_clear_alloc);
        sim.declare_external(&set_req);
        sim.declare_external(&commit_set_req);
        sim.declare_external(&ckpt_save);
        sim.declare_external(&ckpt_restore);
        sim.declare_external(&arch_restore);
        sim.declare_external(&clear_bypass);
        sim.declare_external(&fflags_arch_read);
        sim.declare_external(&fl_count);
        sim.elaborate().expect("elaborate RenameMapCL + FreeList");

        Harness {
            sim,
            rmap,
            fl,
            rename_bundle,
            fl_alloc,
            fl_clear_alloc,
            set_req,
            commit_set_req,
            ckpt_save,
            ckpt_restore,
            arch_restore,
            clear_bypass,
            fflags_arch_read,
            fl_count,
        }
    }
}

#[test]
fn test_reset_init_lookup_rename_intra_bundle_bypass_and_misc() {
    let mut h = Harness::new(None);
    // Initial identity mapping: spec_map == arch_map, boot ckpt slot 0 valid.
    {
        let r = h.rmap.borrow();
        assert_eq!(r.state_spec_map[0][0][0].index, 0);
        assert_eq!(r.state_arch_map[0][0][0].index, 0);
        assert!(r.state_ckpt_valid[0] && r.state_ckpt_boot[0]);
    }

    // Inst 0 renames (class=0, arch=1); Inst 1 looks up (class=0, arch=1) + Misc (class=8, arch=0).
    let mut lreq = RMAP_LOOKUP_REQ_EMPTY;
    lreq.valid[4] = true; // inst 1, src 0
    lreq.arch_reg[4] = RegId {
        reg_class: 0,
        index: 1,
    };
    lreq.valid[5] = true; // inst 1, src 1 (Misc)
    lreq.arch_reg[5] = RegId {
        reg_class: REG_CLASS_MISC,
        index: 0,
    };

    let mut rreq = RMAP_RENAME_REQ_EMPTY;
    rreq.valid[0] = true; // inst 0, dest 0
    rreq.arch_reg[0] = RegId {
        reg_class: 0,
        index: 1,
    };
    rreq.valid[1] = true; // inst 0, dest 1 (Misc)
    rreq.arch_reg[1] = RegId {
        reg_class: REG_CLASS_MISC,
        index: 1,
    };

    let mut lresp = RenameMapLookupResp::default();
    let mut rresp = RenameMapRenameResp::default();
    let rb = h.rename_bundle.clone();
    let fa = h.fl_alloc.clone();
    h.sim.tick_with(|| {
        let fl_resp = fa.call(rmap_pure::build_fl_alloc_req(&rreq));
        let (lr, rr) = rb.call((lreq, rreq, fl_resp, 0));
        lresp = lr;
        rresp = rr;
    });
    h.sim.tick();

    // Inst 0 got first free int phys reg (index 8), prev was 1.
    assert!(rresp.valid[0]);
    assert_eq!(rresp.new_phys_reg[0].index, 8);
    assert_eq!(rresp.prev_phys_reg[0].index, 1);
    // Intra-bundle bypass: inst 1 src 0 saw index 8!
    assert!(lresp.valid[4]);
    assert_eq!(lresp.phys_reg[4].index, 8);
    // Misc identity mapping, no FreeList consumption.
    assert!(lresp.valid[5]);
    assert_eq!(lresp.phys_reg[5].reg_class, REG_CLASS_MISC);
    assert_eq!(rresp.new_phys_reg[1], rresp.prev_phys_reg[1]);
    // Committed to spec_map, arch_map untouched.
    assert_eq!(h.rmap.borrow().state_spec_map[0][0][1].index, 8);
    assert_eq!(h.rmap.borrow().state_arch_map[0][0][1].index, 1);

    // clear_bypass discards pending bypass AND FreeList pending alloc!
    let mut fl_before = 0;
    let fc = h.fl_count.clone();
    h.sim.tick_with(|| fl_before = fc.call(0));
    let mut rreq2 = RMAP_RENAME_REQ_EMPTY;
    rreq2.valid[0] = true;
    rreq2.arch_reg[0] = RegId {
        reg_class: 0,
        index: 2,
    };
    let cb = h.clear_bypass.clone();
    let fca = h.fl_clear_alloc.clone();
    h.sim.tick_with(|| {
        let fl_resp = fa.call(rmap_pure::build_fl_alloc_req(&rreq2));
        let _ = rb.call((RMAP_LOOKUP_REQ_EMPTY, rreq2, fl_resp, 0));
        cb.call(());
        fca.call(());
    });
    h.sim.tick();
    let mut fl_after = 0;
    h.sim.tick_with(|| fl_after = fc.call(0));
    assert_eq!(fl_before, fl_after); // zero leak!
    assert_eq!(h.rmap.borrow().state_spec_map[0][0][2].index, 2); // bypass discarded!
}

#[test]
fn test_set_req_and_bulk_commit_forwarding_and_stale_ckpt_fixup() {
    let mut h = Harness::new(None);

    // set_req updates spec_map only.
    let mut sreq = RMAP_SET_REQ_EMPTY;
    sreq.valid[0] = true;
    sreq.arch_reg[0] = RegId {
        reg_class: 0,
        index: 0,
    };
    sreq.phys_reg[0] = PhysRegId {
        reg_class: 0,
        index: 12,
        flat_index: 12,
    };
    let sr = h.set_req.clone();
    h.sim.tick_with(|| {
        let resp = sr.call((sreq, 0));
        assert!(resp.done[0]);
    });
    h.sim.tick();
    assert_eq!(h.rmap.borrow().state_spec_map[0][0][0].index, 12);
    assert_eq!(h.rmap.borrow().state_arch_map[0][0][0].index, 0);

    // Bulk commit_set_req: two commits to arch (0, 0) in ONE batch -> intra-call forwarding!
    let p10 = PhysRegId {
        reg_class: 0,
        index: 10,
        flat_index: 10,
    };
    let p11 = PhysRegId {
        reg_class: 0,
        index: 11,
        flat_index: 11,
    };
    let mut creq = COMMIT_RMAP_REQ_EMPTY;
    creq.valid = true;
    creq.count = 2;
    creq.arch_reg[0] = RegId {
        reg_class: 0,
        index: 0,
    };
    creq.phys_reg[0] = p10;
    creq.is_commit[0] = true;
    creq.arch_reg[1] = RegId {
        reg_class: 0,
        index: 0,
    };
    creq.phys_reg[1] = p11;
    creq.is_commit[1] = true;

    let cr = h.commit_set_req.clone();
    let mut cresp = CommitRenameMapResp::default();
    h.sim.tick_with(|| cresp = cr.call((creq, 0)));
    h.sim.tick();
    assert!(cresp.ack);
    assert_eq!(cresp.old_phys_reg[0].index, 0);
    assert_eq!(cresp.old_phys_reg[1].index, 10); // forwarded from entry 0!
    assert_eq!(h.rmap.borrow().state_arch_map[0][0][0].index, 11);
    // Boot checkpoint slot 0 was patched from stale 0 -> 10 -> 11!
    assert_eq!(h.rmap.borrow().state_ckpt_map[0][0][0].index, 11);
    // spec_map still 12 (commit does not clobber spec_map!).
    assert_eq!(h.rmap.borrow().state_spec_map[0][0][0].index, 12);

    // fflags_arch_read returns committed fflags flat_index.
    let mut ff_idx = 0;
    let ff = h.fflags_arch_read.clone();
    h.sim.tick_with(|| ff_idx = ff.call(0));
    assert_eq!(
        ff_idx,
        h.rmap.borrow().state_arch_map[0][REG_CLASS_FFLAGS][0].flat_index
    );
}

#[test]
fn test_p8_checkpoint_save_restore_cam_and_arch_restore() {
    let mut h = Harness::new(None);
    let sr = h.set_req.clone();
    let sv = h.ckpt_save.clone();
    let rs = h.ckpt_restore.clone();
    let ar = h.arch_restore.clone();

    // Update spec_map[0][0][1] = 10, save checkpoint slot 1 at (rob_idx=4, gen=0).
    let mut sreq = RMAP_SET_REQ_EMPTY;
    sreq.valid[0] = true;
    sreq.arch_reg[0] = RegId {
        reg_class: 0,
        index: 1,
    };
    sreq.phys_reg[0] = PhysRegId {
        reg_class: 0,
        index: 10,
        flat_index: 10,
    };
    h.sim.tick_with(|| {
        let _ = sr.call((sreq, 0));
        sv.call(RenameMapCheckpointSaveReq {
            valid: true,
            ckpt_id: 1,
            tid: 0,
            seqnum: ProbeVal::new(10),
            rob_idx: 4,
            gen: 0,
            prefix_count: 0,
        });
    });
    h.sim.tick();
    assert!(h.rmap.borrow().state_save_done.get());
    assert_eq!(h.rmap.borrow().state_ckpt_map[1][0][1].index, 10);

    // Update spec_map[0][0][1] = 14, save checkpoint slot 2 at (rob_idx=12, gen=0).
    sreq.phys_reg[0] = PhysRegId {
        reg_class: 0,
        index: 14,
        flat_index: 14,
    };
    h.sim.tick_with(|| {
        let _ = sr.call((sreq, 0));
        sv.call(RenameMapCheckpointSaveReq {
            valid: true,
            ckpt_id: 2,
            tid: 0,
            seqnum: ProbeVal::new(20),
            rob_idx: 12,
            gen: 0,
            prefix_count: 0,
        });
    });
    h.sim.tick();

    // Restore at rob_idx=8 (between slot 1@4 and slot 2@12, alloc_ptr=16, gen=0):
    // CAM must pick slot 1 (rob_idx=4) and invalidate younger slot 2 (rob_idx=12)!
    let mut rresp = RenameMapCheckpointRestoreResp::default();
    h.sim.tick_with(|| {
        rresp = rs.call(RenameMapCheckpointRestoreReq {
            valid: true,
            ckpt_id: 0,
            tid: 0,
            seqnum: ProbeVal::new(15),
            rob_idx: 8,
            boundary_prev: false,
            boot_squash: false,
            alloc_ptr: 16,
            gen: 0,
            live_entries: 16,
        });
    });
    h.sim.tick();
    assert!(rresp.found && rresp.slot == Some(1));
    assert!(h.rmap.borrow().state_restore_done.get());
    assert_eq!(h.rmap.borrow().state_spec_map[0][0][1].index, 10);
    assert!(h.rmap.borrow().state_ckpt_valid[1]);
    assert!(!h.rmap.borrow().state_ckpt_valid[2]); // younger invalidated!

    // Trap arch_map_restore copies arch_map -> spec_map, clears slot 1, re-seeds boot slot 0.
    h.sim
        .tick_with(|| ar.call(RenameMapArchRestoreReq { tid: 0 }));
    h.sim.tick();
    assert_eq!(h.rmap.borrow().state_spec_map[0][0][1].index, 1);
    assert!(!h.rmap.borrow().state_ckpt_valid[1]);
    assert!(h.rmap.borrow().state_ckpt_valid[0] && h.rmap.borrow().state_ckpt_boot[0]);
}

#[test]
fn test_reset_seed_invariance_and_fst_trace() {
    fn run(seed: Option<u64>) -> usize {
        let mut h = Harness::new(seed);
        let mut rreq = RMAP_RENAME_REQ_EMPTY;
        rreq.valid[0] = true;
        rreq.arch_reg[0] = RegId {
            reg_class: 0,
            index: 3,
        };
        let rb = h.rename_bundle.clone();
        let fa = h.fl_alloc.clone();
        h.sim.tick_with(|| {
            let fl_resp = fa.call(rmap_pure::build_fl_alloc_req(&rreq));
            let _ = rb.call((RMAP_LOOKUP_REQ_EMPTY, rreq, fl_resp, 0));
        });
        h.sim.tick();
        let idx = h.rmap.borrow().state_spec_map[0][0][3].index;
        idx
    }
    assert_eq!(run(None), 8);
    assert_eq!(run(Some(42)), 8);
    assert_eq!(run(Some(7)), 8);

    let mut h = Harness::new(None);
    let path = std::env::temp_dir().join("nova_rename_map_trace.fst");
    h.sim.trace_fst(&path).expect("trace starts");
    h.sim.tick_reset();
    h.sim.tick();
    assert!(h.rmap.borrow().state_ckpt_valid[0] && h.rmap.borrow().state_ckpt_boot[0]);
    h.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
    let _ = h.fl;
}
