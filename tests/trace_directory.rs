//! Phase 1L standalone acceptance tests for `TraceDirectoryCL` (TraceCache §§2–3, 4.1).

use nova::cl::trace_directory::{
    TraceContextId, TraceContinuationState, TraceDirInstallReq, TraceDirInvKind, TraceDirectoryCL,
    TraceDualLookupReq, TraceFtPath, TraceLookupLaneReq,
};
use nova::cl::types::{FtToken, ICacheLineRef, ICACHE_LINE_REF_EMPTY};
use ratchet::Sim;

fn mk_ctx(satp: u64) -> TraceContextId {
    TraceContextId {
        priv_mode: 1,
        virt: false,
        satp,
        vsatp: 0,
        hgatp: 0,
        perm_bits: 0x5,
    }
}

fn mk_path(ft_count: u8, bases: [u64; 4], succs: [u64; 4], lref0: ICacheLineRef) -> TraceFtPath {
    TraceFtPath {
        ft_count,
        window_bases: bases,
        internal_successors: succs,
        line_refs: [lref0, ICACHE_LINE_REF_EMPTY, ICACHE_LINE_REF_EMPTY, ICACHE_LINE_REF_EMPTY],
    }
}

#[test]
fn dual_bank_conflict_defers_younger_and_variants_are_bounded() {
    let mut sim = Sim::new();
    let dir = sim.add(TraceDirectoryCL::<128, 4, 4, 2>::construct());
    sim.elaborate().unwrap();

    let ctx = mk_ctx(0x8000_0000_0000_0001);
    let lref = ICacheLineRef { valid: true, set: 3, way: 1, gen: 2 };

    // Install variant 1 at 0x1000 (bank 0): 2 FTs, successor 0x2020.
    dir.borrow_mut().install(TraceDirInstallReq {
        start_pc: 0x1000,
        tid: 0,
        ctx,
        bank0_count: 8,
        bank1_count: 4,
        full_scalar_bank0: true,
        path: mk_path(2, [0x1000, 0x2020, 0, 0], [0x2020, 0, 0, 0], lref),
        cont_valid: false,
        cont_window_base: 0,
        cont_resume_granule: 0,
    });
    sim.tick();
    let v1_idx = dir.borrow().last_installed_idx;

    // Install variant 2 at 0x1000: 2 FTs, successor 0x3040.
    dir.borrow_mut().install(TraceDirInstallReq {
        start_pc: 0x1000,
        tid: 0,
        ctx,
        bank0_count: 6,
        bank1_count: 0,
        full_scalar_bank0: false,
        path: mk_path(2, [0x1000, 0x3040, 0, 0], [0x3040, 0, 0, 0], lref),
        cont_valid: false,
        cont_window_base: 0,
        cont_resume_granule: 0,
    });
    sim.tick();
    let v2_idx = dir.borrow().last_installed_idx;
    assert_ne!(v1_idx, v2_idx);

    // Install duplicate of variant 1 -> replaces v1_idx in place (no 3rd variant).
    dir.borrow_mut().install(TraceDirInstallReq {
        start_pc: 0x1000,
        tid: 0,
        ctx,
        bank0_count: 8,
        bank1_count: 5,
        full_scalar_bank0: true,
        path: mk_path(2, [0x1000, 0x2020, 0, 0], [0x2020, 0, 0, 0], lref),
        cont_valid: false,
        cont_window_base: 0,
        cont_resume_granule: 0,
    });
    sim.tick();
    assert_eq!(dir.borrow().last_installed_idx, v1_idx);

    // Install variant 3 (successor 0x4060) -> hits MAX_VARIANTS=2, replaces LRU variant (v2_idx)!
    dir.borrow_mut().install(TraceDirInstallReq {
        start_pc: 0x1000,
        tid: 0,
        ctx,
        bank0_count: 7,
        bank1_count: 0,
        full_scalar_bank0: false,
        path: mk_path(2, [0x1000, 0x4060, 0, 0], [0x4060, 0, 0, 0], lref),
        cont_valid: false,
        cont_window_base: 0,
        cont_resume_granule: 0,
    });
    sim.tick();
    assert_eq!(dir.borrow().last_installed_idx, v2_idx);

    // Install another start at 0x1020 (bank 1).
    dir.borrow_mut().install(TraceDirInstallReq {
        start_pc: 0x1020,
        tid: 0,
        ctx,
        bank0_count: 4,
        bank1_count: 0,
        full_scalar_bank0: false,
        path: mk_path(1, [0x1020, 0, 0, 0], [0, 0, 0, 0], lref),
        cont_valid: false,
        cont_window_base: 0,
        cont_resume_granule: 0,
    });
    sim.tick();

    // Dual lookup on SAME bank (0x1000 bank 0 + 0x1080 bank 0) => lane 0 hits, lane 1 deferred (NOT miss).
    let resp_conflict = dir.borrow_mut().lookup_dual(TraceDualLookupReq {
        lanes: [
            TraceLookupLaneReq {
                valid: true,
                tid: 0,
                start_pc: 0x1000,
                ctx,
                ft_token: FtToken { valid: true, tid: 0, slot: 0, offset: 0, gen: 1 },
                known_ft_count: 2,
                known_successors: [0x2020, 0, 0, 0],
            },
            TraceLookupLaneReq {
                valid: true,
                tid: 0,
                start_pc: 0x1080,
                ctx,
                ft_token: FtToken { valid: true, tid: 0, slot: 0, offset: 1, gen: 1 },
                known_ft_count: 1,
                known_successors: [0; 4],
            },
        ],
    });
    assert!(resp_conflict.lanes[0].hit && resp_conflict.lanes[0].matched_fts == 2);
    assert!(resp_conflict.lanes[1].deferred_bank_conflict);
    assert!(!resp_conflict.lanes[1].definite_miss);

    // Dual lookup on DIFFERENT banks (0x1000 bank 0 + 0x1020 bank 1) => both hit!
    let resp_dual = dir.borrow_mut().lookup_dual(TraceDualLookupReq {
        lanes: [
            TraceLookupLaneReq {
                valid: true,
                tid: 0,
                start_pc: 0x1000,
                ctx,
                ft_token: FtToken::default(),
                known_ft_count: 2,
                known_successors: [0x4060, 0, 0, 0],
            },
            TraceLookupLaneReq {
                valid: true,
                tid: 0,
                start_pc: 0x1020,
                ctx,
                ft_token: FtToken::default(),
                known_ft_count: 1,
                known_successors: [0; 4],
            },
        ],
    });
    assert!(resp_dual.lanes[0].hit && resp_dual.lanes[0].entry_idx as usize == v2_idx);
    assert!(resp_dual.lanes[1].hit && resp_dual.lanes[1].matched_fts == 1);
}

#[test]
fn context_mismatch_invalidation_and_continuation_cancel() {
    let mut sim = Sim::new();
    let dir = sim.add(TraceDirectoryCL::<128, 4, 4, 2>::construct());
    sim.elaborate().unwrap();

    let ctx_a = mk_ctx(0x100);
    let ctx_b = mk_ctx(0x200);
    let lref = ICacheLineRef { valid: true, set: 9, way: 2, gen: 4 };

    dir.borrow_mut().install(TraceDirInstallReq {
        start_pc: 0x2000,
        tid: 0,
        ctx: ctx_a,
        bank0_count: 8,
        bank1_count: 0,
        full_scalar_bank0: true,
        path: mk_path(2, [0x2000, 0x2020, 0, 0], [0x2020, 0, 0, 0], lref),
        cont_valid: true,
        cont_window_base: 0x2020,
        cont_resume_granule: 4,
    });
    sim.tick();
    let eidx = dir.borrow().last_installed_idx;
    let ver = dir.borrow().last_installed_version;

    // Different context must miss.
    let miss = dir.borrow_mut().lookup_dual(TraceDualLookupReq {
        lanes: [
            TraceLookupLaneReq {
                valid: true,
                tid: 0,
                start_pc: 0x2000,
                ctx: ctx_b,
                ft_token: FtToken::default(),
                known_ft_count: 1,
                known_successors: [0; 4],
            },
            TraceLookupLaneReq::default(),
        ],
    });
    assert!(!miss.lanes[0].hit && miss.lanes[0].definite_miss);

    // Register continuation tied to eidx, then invalidate by line_ref -> kills both entry & continuation.
    dir.borrow_mut().set_continuation(TraceContinuationState {
        valid: true,
        pred_entry_idx: eidx as u16,
        pred_version: ver,
        ft_token: FtToken::default(),
        window_base: 0x2020,
        resume_granule: 4,
    });
    sim.tick();
    assert!(dir.borrow().pending_cont.valid);

    dir.borrow_mut().invalidate(TraceDirInvKind::ByLineRef(lref));
    sim.tick();
    assert!(!dir.borrow().entries[eidx].valid);
    assert!(!dir.borrow().pending_cont.valid);
    assert_ne!(dir.borrow().versions[eidx], ver);
}
