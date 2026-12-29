//! Block-level tests for ROBCL (insert + SRE allocation, WB completion +
//! ADR-0040 Mechanism-2 oldest-fault slot, ADR-0005/P5/P7 simultaneous 2-phase
//! squash walk + free-on-complete reclaimed gate + SRE drain, ADR-0048 O(1)
//! rob_peek, seed invariance, reset, and FST trace).

use nova::cl::csr_file::{TRAP_IDX_MSTATUS, TRAP_IDX_PRV};
use nova::cl::params::{MAX_DEST_REGS, MAX_WIDTH};
use nova::cl::rob::{ROBCL, ROB_POLICY_DYNAMIC};
use nova::cl::types::{
    FaultInfo, PhysRegId, ROBCkptRestoreReq, ROBCkptRestoreResp, ROBCkptSaveReq, ROBCkptSaveResp,
    ROBClearCanCommitReq, ROBClearCanCommitResp, ROBFindReq, ROBFindResp, ROBInsertInst,
    ROBReadHeadReq, ROBReadHeadResp, ROBRetireReq, ROBRetireResp, ROBSquashReq, ROBSquashResp,
    RegId, RenameROBInsertReq, RenameROBInsertResp, RenameROBSquashWalkReq,
    RenameROBSquashWalkResp, SreThreadShadow, WBToROBUpdate, REG_CLASS_INT,
    ROB_INSERT_INST_EMPTY, SRE_ACTIVE, SRE_IDLE, SRE_SQUASHING, TRAP_UPDATE_EMPTY,
};
use ratchet::{bind, Caller, CompHandle, Sim, ProbeVal};

// Small 16-entry ROB, 1 thread, insert=4, commit=4, squash=4, ckpts=8.
type DUT = ROBCL<16, 1, 4, 4, 4, 8>;

fn mk_inst(seqnum: u64, dest_arch: usize, dest_phys: usize) -> ROBInsertInst {
    let mut inst = ROB_INSERT_INST_EMPTY;
    inst.seqnum = ProbeVal::new(seqnum);
    inst.tid = 0;
    inst.pc = 0x1000 + seqnum * 4;
    inst.num_dests = 1;
    inst.flat_dest_reg[0] = RegId {
        reg_class: REG_CLASS_INT,
        index: dest_arch,
    };
    inst.phys_dest_reg[0] = PhysRegId {
        reg_class: REG_CLASS_INT,
        index: dest_phys,
        flat_index: dest_phys,
    };
    inst
}

struct Harness {
    sim: Sim,
    dut: CompHandle<DUT>,
    insert: Caller<RenameROBInsertReq<4>, RenameROBInsertResp<4, 1>>,
    read_head: Caller<ROBReadHeadReq, ROBReadHeadResp<4, 1>>,
    find: Caller<ROBFindReq, ROBFindResp>,
    peek: Caller<ROBFindReq, ROBFindResp>,
    retire: Caller<ROBRetireReq, ROBRetireResp>,
    squash: Caller<ROBSquashReq, ROBSquashResp<1>>,
    clear_cc: Caller<ROBClearCanCommitReq, ROBClearCanCommitResp>,
    wb: Caller<WBToROBUpdate<MAX_WIDTH, MAX_DEST_REGS>, ()>,
    walk: Caller<RenameROBSquashWalkReq, RenameROBSquashWalkResp<4>>,
    sre_q: Caller<(), [SreThreadShadow; 1]>,
    ckpt_save: Caller<ROBCkptSaveReq, ROBCkptSaveResp>,
    ckpt_restore: Caller<ROBCkptRestoreReq, ROBCkptRestoreResp>,
}

impl Harness {
    fn new(seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let dut = sim.add_named("rob", DUT::construct(ROB_POLICY_DYNAMIC, 16));

        let mut insert = Caller::unbound();
        let mut read_head = Caller::unbound();
        let mut find = Caller::unbound();
        let mut peek = Caller::unbound();
        let mut retire = Caller::unbound();
        let mut squash = Caller::unbound();
        let mut clear_cc = Caller::unbound();
        let mut wb = Caller::unbound();
        let mut walk = Caller::unbound();
        let mut sre_q = Caller::unbound();
        let mut ckpt_save = Caller::unbound();
        let mut ckpt_restore = Caller::unbound();

        bind(&mut insert, &dut, DUT::rob_insert_ref());
        bind(&mut read_head, &dut, DUT::rob_read_head_ref());
        bind(&mut find, &dut, DUT::rob_find_ref());
        bind(&mut peek, &dut, DUT::rob_peek_ref());
        bind(&mut retire, &dut, DUT::rob_retire_ref());
        bind(&mut squash, &dut, DUT::rob_squash_ref());
        bind(&mut clear_cc, &dut, DUT::rob_clear_can_commit_ref());
        bind(&mut wb, &dut, DUT::rob_wb_update_ref());
        bind(&mut walk, &dut, DUT::rob_squash_walk_ref());
        bind(&mut sre_q, &dut, DUT::rob_sre_query_ref());
        bind(&mut ckpt_save, &dut, DUT::rob_ckpt_save_ref());
        bind(&mut ckpt_restore, &dut, DUT::rob_ckpt_restore_ref());

        sim.declare_external(&insert);
        sim.declare_external(&read_head);
        sim.declare_external(&find);
        sim.declare_external(&peek);
        sim.declare_external(&retire);
        sim.declare_external(&squash);
        sim.declare_external(&clear_cc);
        sim.declare_external(&wb);
        sim.declare_external(&walk);
        sim.declare_external(&sre_q);
        sim.declare_external(&ckpt_save);
        sim.declare_external(&ckpt_restore);
        sim.elaborate().expect("elaborate ROBCL");

        Harness {
            sim,
            dut,
            insert,
            read_head,
            find,
            peek,
            retire,
            squash,
            clear_cc,
            wb,
            walk,
            sre_q,
            ckpt_save,
            ckpt_restore,
        }
    }
}

#[test]
fn test_insert_wb_mechanism2_oldest_fault_peek_and_retire() {
    let mut h = Harness::new(None);
    let ins = h.insert.clone();
    let wb = h.wb.clone();
    let rh = h.read_head.clone();
    let pk = h.peek.clone();
    let ret = h.retire.clone();

    // Insert 3 instructions (seqnum 1, 2, 3 -> rob_idx 0, 1, 2, alloc_no 0, 1, 2).
    let mut ireq = RenameROBInsertReq::<4>::default();
    for k in 0..3 {
        ireq.valid[k] = true;
        ireq.inst[k] = mk_inst((k + 1) as u64, k + 1, 32 + k);
        ireq.allocated_new[k][0] = true;
    }
    let mut iresp = RenameROBInsertResp::<4, 1>::default();
    h.sim.tick_with(|| iresp = ins.call(ireq));
    assert!(iresp.ack[0] && iresp.ack[1] && iresp.ack[2]);
    assert_eq!(iresp.rob_idx[0], 0);
    assert_eq!(iresp.rob_idx[2], 2);
    assert_eq!(iresp.rob_alloc_no[2], 2);
    assert_eq!(iresp.sre_id[0], 0);

    // O(1) rob_peek finds slot 1.
    let mut presp = ROBFindResp::default();
    h.sim.tick_with(|| {
        presp = pk.call(ROBFindReq {
            tid: 0,
            seqnum: ProbeVal::new(2),
            rob_idx: 1,
            rob_gen: 0,
        })
    });
    assert!(presp.found);
    assert_eq!(presp.inst.seqnum.probe_value(), 2);

    // Out-of-order WB: younger fault (seqnum 3, rob_idx 2) arrives first,
    // then older fault (seqnum 2, rob_idx 1) overrides Mechanism-2 fault slot,
    // while seqnum 1 (rob_idx 0) completes benignly.
    let mut wreq = WBToROBUpdate::<MAX_WIDTH, MAX_DEST_REGS>::default();
    wreq.valid[0] = true;
    wreq.seqnum[0] = ProbeVal::new(3);
    wreq.rob_idx[0] = 2;
    wreq.set_completed[0] = true;
    wreq.fault[0] = FaultInfo {
        fault_valid: true,
        fault_code: 7,
        fault_addr: 0xDEAD,
        fault_addr2: 0,
        fault_inst: 0,
    };
    wreq.valid[1] = true;
    wreq.seqnum[1] = ProbeVal::new(2);
    wreq.rob_idx[1] = 1;
    wreq.set_completed[1] = true;
    wreq.fault[1] = FaultInfo {
        fault_valid: true,
        fault_code: 5,
        fault_addr: 0xBEEF,
        fault_addr2: 0,
        fault_inst: 0,
    };
    let mut tu = TRAP_UPDATE_EMPTY;
    tu.present[TRAP_IDX_PRV] = true;
    tu.values[TRAP_IDX_PRV] = 3;
    tu.present[TRAP_IDX_MSTATUS] = true;
    tu.values[TRAP_IDX_MSTATUS] = 0x1800;
    wreq.trap_updates[1] = Some(tu);
    wreq.valid[2] = true;
    wreq.seqnum[2] = ProbeVal::new(1);
    wreq.rob_idx[2] = 0;
    wreq.set_completed[2] = true;

    h.sim.tick_with(|| wb.call(wreq));

    // Head is seqnum 1 (benign) -> does NOT see seqnum 2's fault!
    let mut hresp = ROBReadHeadResp::<4, 1>::default();
    h.sim.tick_with(|| hresp = rh.call(ROBReadHeadReq { tid: 0 }));
    assert!(hresp.head_valid && hresp.head_ready);
    assert_eq!(hresp.head_inst.seqnum.probe_value(), 1);
    assert!(!hresp.head_inst.fault.fault_valid);

    // Retire seqnum 1 -> head becomes seqnum 2, which sees Mechanism-2 fault (code 5) + trap_updates!
    let mut rresp = ROBRetireResp::default();
    h.sim.tick_with(|| {
        rresp = ret.call(ROBRetireReq {
            tid: 0,
            count: 1,
            squashed_only: false,
        })
    });
    assert_eq!(rresp.count_actual, 1);

    h.sim.tick_with(|| hresp = rh.call(ROBReadHeadReq { tid: 0 }));
    assert_eq!(hresp.head_inst.seqnum.probe_value(), 2);
    assert!(hresp.head_inst.fault.fault_valid);
    assert_eq!(hresp.head_inst.fault.fault_code, 5);
    assert_eq!(hresp.head_inst.trap_prv, Some(3));
    assert_eq!(hresp.head_inst.trap_mstatus, Some(0x1800));
}

#[test]
fn test_squash_2phase_walk_reclaimed_gate_and_sre_drain() {
    let mut h = Harness::new(Some(42));
    let ins = h.insert.clone();
    let sq = h.squash.clone();
    let wk = h.walk.clone();
    let ret = h.retire.clone();
    let sq_q = h.sre_q.clone();

    // Insert 4 instructions (seqnum 1..4, rob_idx 0..3, alloc_no 0..3) into SRE 0.
    let mut ireq = RenameROBInsertReq::<4>::default();
    for k in 0..4 {
        ireq.valid[k] = true;
        ireq.inst[k] = mk_inst((k + 1) as u64, k + 1, 40 + k);
        ireq.allocated_new[k][0] = true;
        ireq.set_can_commit[k] = true;
        ireq.set_executed[k] = true;
    }
    h.sim.tick_with(|| {
        let _ = ins.call(ireq);
    });
    h.sim.tick();
    assert_eq!(h.dut.borrow().state_sre_list[0][0].state, SRE_ACTIVE);

    // Squash after rob_idx=1 (alloc_no=1): entries 2 & 3 become squashed, SRE 0 -> SQUASHING.
    h.sim.tick_with(|| {
        let _ = sq.call(ROBSquashReq {
            tid: 0,
            seqnum: ProbeVal::new(2),
            bc_thread_exiting: false,
            rob_idx: Some(1),
            boundary_prev: false,
        });
    });
    h.sim.tick();
    assert_eq!(h.dut.borrow().state_sre_list[0][0].state, SRE_SQUASHING);
    assert_eq!(h.dut.borrow().state_sre_list[0][0].boundary_pos, 1);

    // Check SRE shadow query exports SQUASHING state.
    let mut sh = [SreThreadShadow::default(); 1];
    h.sim.tick_with(|| sh = sq_q.call(()));
    assert_eq!(sh[0].entries[0].state, SRE_SQUASHING);
    assert_eq!(sh[0].entries[0].boundary_pos, 1);

    // Simultaneous 2-phase squash walk (boundary rob_idx=1):
    // Phase 2 replays survivors (seqnum 1, 2 -> phase=0), Phase 3 frees squashed (seqnum 4, 3 -> phase=1).
    let mut wresp = RenameROBSquashWalkResp::<4>::default();
    h.sim.tick_with(|| {
        wresp = wk.call(RenameROBSquashWalkReq {
            walk_req: true,
            tid: 0,
            start_seqnum: ProbeVal::new(2),
            start_rob_idx: Some(1),
            boundary_prev: false,
            ckpt_seqnum: ProbeVal::new(0),
            cmt_fip_full: false,
        });
    });
    assert!(wresp.replay_walk_done && wresp.free_walk_done);
    assert_eq!(wresp.phase, [0, 0, 1, 1]);
    assert_eq!(wresp.seqnum.map(|v| v.probe_value()), [1, 2, 4, 3]);

    // Retire survivors (seqnum 1, 2), then squashed_only drain (seqnum 3, 4 now reclaimed!) -> SRE 0 recycles to IDLE!
    let mut r1 = ROBRetireResp::default();
    h.sim.tick_with(|| {
        r1 = ret.call(ROBRetireReq {
            tid: 0,
            count: 2,
            squashed_only: false,
        })
    });
    assert_eq!(r1.count_actual, 2);

    let mut r2 = ROBRetireResp::default();
    h.sim.tick_with(|| {
        r2 = ret.call(ROBRetireReq {
            tid: 0,
            count: 4,
            squashed_only: true,
        })
    });
    assert_eq!(r2.count_actual, 2);
    h.sim.tick();
    assert_eq!(h.dut.borrow().state_count[0], 0);
    assert_eq!(h.dut.borrow().state_sre_list[0][0].state, SRE_IDLE);

    // Reset + FST trace smoke.
    let path = std::env::temp_dir().join("nova_rob_trace.fst");
    h.sim.trace_fst(&path).expect("trace starts");
    h.sim.tick_reset();
    h.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
    let _ = (&h.find, &h.clear_cc, &h.ckpt_save, &h.ckpt_restore);
}


#[test]
fn test_adr0005_rob_tag_wrap_and_full_rob_prev() {
    use nova::cl::types::pure::{
        rob_tag_older, rob_tag_older_or_eq, rob_tag_pack, rob_tag_prev, rob_tag_unpack_gen,
        rob_tag_unpack_idx,
    };
    let max_e = 192usize;

    // Pack / unpack roundtrip across all 4 generations.
    for g in 0u8..4u8 {
        for idx in [0usize, 1, 95, 191] {
            let tag = rob_tag_pack(g, idx);
            assert_eq!(rob_tag_unpack_gen(tag), g);
            assert_eq!(rob_tag_unpack_idx(tag), idx);
        }
    }

    // Wrap across gen 3 -> 0: (3, 191) is older than (0, 0).
    assert!(rob_tag_older(3, 191, 0, 0, max_e));
    assert!(!rob_tag_older(0, 0, 3, 191, max_e));
    assert!(rob_tag_older_or_eq(3, 191, 3, 191, max_e));

    // Predecessor across gen 0 -> 3 underflow.
    assert_eq!(rob_tag_prev(0, 0, max_e), (3, 191));
    assert_eq!(rob_tag_prev(2, 10, max_e), (2, 9));

    // Full-ROB edge case: head=(0, 0), youngest=(0, 191), prev(head)=(3, 191).
    // prev(head) must still be strictly older than youngest (distance 192 < 2*192).
    let (pg, pi) = rob_tag_prev(0, 0, max_e);
    assert!(rob_tag_older(pg, pi, 0, 191, max_e));
    assert!(!rob_tag_older(0, 191, pg, pi, max_e));
}
