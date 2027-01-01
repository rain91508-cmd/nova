//! Block-level tests for DispatchCL (ADR 0033 batched dispatch + intra-batch
//! shadow + producer/dependency wiring, ADR 0041 FENCE/acquire SQ placeholder,
//! P5 malformed mem_size gate, P7-D4 position-domain squash drain, and W4
//! backward-bus block/unblock), converted from
//! `o3-block-tests/Dispatch/test_dispatch_cl{,_adr0033}.py`.

use nova::cl::dispatch::{DispatchCL, FSM_BLOCKED, FSM_RUNNING};
use nova::cl::params::{
    CLUSTER_BASE_FLOAT, CLUSTER_BASE_INT, CLUSTER_FLOAT, CLUSTER_INT, CLUSTER_MEM, NUM_CLUSTERS,
};
use nova::cl::types::{
    DispatchBackwardContrib, DispatchSquashReq, IQDepReq, IQDispatchBatchReq, IQDispatchBatchResp,
    InstCategory, LSQInsertLoadReq, LSQInsertStoreReq, PhysRegId, RenameInstRecord, RenameToIEWReq,
    FAULT_ILLEGAL_INSTRUCTION, IQ_DISPATCH_BATCH_REQ_EMPTY, IQ_DISPATCH_BATCH_RESP_EMPTY,
    LSQ_INSERT_LOAD_REQ_EMPTY, LSQ_INSERT_STORE_REQ_EMPTY,
    REG_CLASS_INT, RENAME_INST_RECORD_EMPTY, RENAME_TO_IEW_REQ_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim, ProbeVal};

// ---- Mock partners (§2 compliant) ----

#[cl_component]
struct MockClusterIQ {
    #[state(default = 16)]
    pub free: usize,
    #[state(default = 0)]
    pub next_idx: usize,
    #[state(default = [IQ_DISPATCH_BATCH_REQ_EMPTY; 8])]
    pub batches: [IQDispatchBatchReq; 8],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub in_q: PendingBatch<IQDispatchBatchReq, 8>,
}
impl MockClusterIQ {
    fn construct(free: usize) -> Self {
        let mut s = Self::cl_new();
        s.free = free;
        s
    }
}
#[cl_impl]
impl MockClusterIQ {
    #[callee]
    pub fn free_count(&self) -> usize {
        self.free
    }
    #[callee(rdy = self.free > 0)]
    pub fn iq_dispatch(&mut self, batch: IQDispatchBatchReq) -> IQDispatchBatchResp {
        self.in_q.push(batch);
        let mut resp = IQ_DISPATCH_BATCH_RESP_EMPTY;
        let mut i = 0;
        while i < batch.count && i < self.free {
            resp.indices[i] = self.next_idx.wrapping_add(i);
            i += 1;
        }
        resp.count = i;
        resp
    }
    #[commit]
    pub fn commit(&mut self) {
        for b in self.in_q.drain() {
            if self.len < 8 {
                self.batches[self.len] = b;
                self.len += 1;
            }
            self.next_idx = self.next_idx.wrapping_add(b.count);
        }
    }
}

#[cl_component]
struct MockLSQ {
    #[state(default = false)]
    pub stall_load: bool,
    #[state(default = false)]
    pub stall_store: bool,
    #[state(default = [LSQ_INSERT_LOAD_REQ_EMPTY; 16])]
    pub loads: [LSQInsertLoadReq; 16],
    #[state(default = 0)]
    pub load_len: usize,
    #[state(default = [LSQ_INSERT_STORE_REQ_EMPTY; 16])]
    pub stores: [LSQInsertStoreReq; 16],
    #[state(default = 0)]
    pub store_len: usize,
    #[pending]
    pub load_q: PendingBatch<LSQInsertLoadReq, 16>,
    #[pending]
    pub store_q: PendingBatch<LSQInsertStoreReq, 16>,
}
impl MockLSQ {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl MockLSQ {
    #[callee(rdy = !self.stall_load)]
    pub fn insert_load(&mut self, req: LSQInsertLoadReq) -> usize {
        let idx = self.load_len.wrapping_add(self.load_q.len());
        self.load_q.push(req);
        idx
    }
    #[callee]
    pub fn mb_free_entries(&self) -> usize {
        8
    }
    #[callee]
    pub fn psq_free_credits(&self) -> usize {
        16
    }
    #[callee(rdy = !self.stall_store)]
    pub fn insert_store(&mut self, req: LSQInsertStoreReq) -> usize {
        let idx = self.store_len.wrapping_add(self.store_q.len());
        self.store_q.push(req);
        idx
    }
    #[commit]
    pub fn commit(&mut self) {
        for l in self.load_q.drain() {
            if self.load_len < 16 {
                self.loads[self.load_len] = l;
                self.load_len += 1;
            }
        }
        for s in self.store_q.drain() {
            if self.store_len < 16 {
                self.stores[self.store_len] = s;
                self.store_len += 1;
            }
        }
    }
}

#[cl_component]
struct MockSB {
    #[state(default = [true; 64])]
    pub ready: [bool; 64],
    #[state(default = [0; 64])]
    pub prod: [usize; 64],
    #[state(default = [(0, 0); 32])]
    pub set_log: [(usize, usize); 32],
    #[state(default = 0)]
    pub set_len: usize,
    #[pending]
    pub set_q: PendingBatch<(usize, usize), 32>,
}
impl MockSB {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl MockSB {
    #[callee]
    pub fn set_producer(&mut self, flat: usize, gid: usize, _tag: u16) {
        self.set_q.push((flat, gid));
    }
    #[callee]
    pub fn get_producer(&self, flat: usize) -> (bool, usize, u16) {
        if flat < 64 {
            (self.ready[flat], self.prod[flat], nova::cl::types::ROB_TAG_NONE)
        } else {
            (true, 0, nova::cl::types::ROB_TAG_NONE)
        }
    }
    #[commit]
    pub fn commit(&mut self) {
        for (f, g) in self.set_q.drain() {
            if self.set_len < 32 {
                self.set_log[self.set_len] = (f, g);
                self.set_len += 1;
            }
            if f < 64 {
                self.ready[f] = false;
                self.prod[f] = g;
            }
        }
    }
}

#[cl_component]
struct DepSink {
    #[state(default = [IQDepReq { producer_gid: 0, consumer_gid: 0, src_idx: 0, producer_seqnum: ProbeVal::new(0), producer_tag: 0 }; 32])]
    pub items: [IQDepReq; 32],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub in_q: PendingBatch<IQDepReq, 32>,
}
impl DepSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl DepSink {
    #[callee]
    pub fn recv(&mut self, req: IQDepReq) {
        self.in_q.push(req);
    }
    #[commit]
    pub fn commit(&mut self) {
        for r in self.in_q.drain() {
            if self.len < 32 {
                self.items[self.len] = r;
                self.len += 1;
            }
        }
    }
}

#[cl_component]
struct BCSink {
    #[state(default = DispatchBackwardContrib { iew_block: [false], iew_unblock: [false], free_disp_entries: [16] })]
    pub last: DispatchBackwardContrib<1>,
    #[pending]
    pub in_q: PendingBatch<DispatchBackwardContrib<1>, 4>,
}
impl BCSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl BCSink {
    #[callee]
    pub fn recv(&mut self, c: DispatchBackwardContrib<1>) {
        self.in_q.push(c);
    }
    #[commit]
    pub fn commit(&mut self) {
        for c in self.in_q.drain() {
            self.last = c;
        }
    }
}

fn mk_phys(flat: usize) -> PhysRegId {
    PhysRegId {
        reg_class: REG_CLASS_INT,
        index: flat,
        flat_index: flat,
    }
}

fn mk_rec(seqnum: u64, alloc_no: i64, cat: InstCategory) -> RenameInstRecord {
    let mut r = RENAME_INST_RECORD_EMPTY;
    r.seqnum = ProbeVal::new(seqnum);
    r.tid = 0;
    r.pc = 0x1000 + seqnum * 4;
    r.category = cat;
    r.rob_idx = seqnum as usize;
    r.alloc_no = alloc_no;
    r
}

struct Harness {
    sim: Sim,
    dut: CompHandle<DispatchCL<1, 4, 8>>,
    iqs: Vec<CompHandle<MockClusterIQ>>,
    lsq: CompHandle<MockLSQ>,
    sb: CompHandle<MockSB>,
    dep: CompHandle<DepSink>,
    bc: CompHandle<BCSink>,
    rename_in: Caller<RenameToIEWReq, ()>,
    squash_in: Caller<DispatchSquashReq, ()>,
}

impl Harness {
    fn new(seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let dut = sim.add_named("dispatch", DispatchCL::<1, 4, 8>::construct());
        let mut iqs = Vec::new();
        for c in 0..NUM_CLUSTERS {
            iqs.push(sim.add_named(&format!("iq_{c}"), MockClusterIQ::construct(16)));
        }
        let lsq = sim.add_named("lsq", MockLSQ::construct());
        let sb = sim.add_named("sb", MockSB::construct());
        let dep = sim.add_named("dep", DepSink::construct());
        let bc = sim.add_named("bc", BCSink::construct());

        {
            let mut d = dut.borrow_mut();
            for c in 0..NUM_CLUSTERS {
                bind(&mut d.iq_dispatch[c], &iqs[c], MockClusterIQ::iq_dispatch_ref());
                bind(&mut d.iq_free_count[c], &iqs[c], MockClusterIQ::free_count_ref());
            }
            bind(&mut d.lsq_insert_load, &lsq, MockLSQ::insert_load_ref());
            bind(&mut d.lsq_insert_store, &lsq, MockLSQ::insert_store_ref());
            bind(&mut d.lsq_mb_free, &lsq, MockLSQ::mb_free_entries_ref());
            bind(&mut d.lsq_psq_free, &lsq, MockLSQ::psq_free_credits_ref());
            bind(&mut d.sb_set_producer, &sb, MockSB::set_producer_ref());
            bind(&mut d.sb_get_producer, &sb, MockSB::get_producer_ref());
            bind(&mut d.iq_set_dependency, &dep, DepSink::recv_ref());
            bind(&mut d.bc_contribution, &bc, BCSink::recv_ref());
        }

        let mut rename_in = Caller::unbound();
        let mut squash_in = Caller::unbound();
        bind(&mut rename_in, &dut, DispatchCL::<1, 4, 8>::rename_to_iew_ref());
        bind(&mut squash_in, &dut, DispatchCL::<1, 4, 8>::ic_squash_ref());
        sim.declare_external(&rename_in);
        sim.declare_external(&squash_in);
        sim.elaborate().expect("elaborate DispatchCL");

        Harness {
            sim,
            dut,
            iqs,
            lsq,
            sb,
            dep,
            bc,
            rename_in,
            squash_in,
        }
    }

    fn deps(&self) -> Vec<IQDepReq> {
        let b = self.dep.borrow();
        let mut out = b.items[..b.len].to_vec();
        out.extend_from_slice(b.in_q.as_slice());
        out
    }

    fn sb_sets(&self) -> Vec<(usize, usize)> {
        let b = self.sb.borrow();
        let mut out = b.set_log[..b.set_len].to_vec();
        out.extend_from_slice(b.set_q.as_slice());
        out
    }
}

#[test]
fn test_adr0033_batched_dispatch_intra_batch_shadow_and_sb_producers() {
    let mut h = Harness::new(None);
    // Seed Scoreboard: flat 20 is not-ready, produced by gid=7.
    {
        let mut sb = h.sb.borrow_mut();
        sb.ready[20] = false;
        sb.prod[20] = 7;
    }

    // Bundle of 2 instructions:
    // Inst 0 (Int): src=20 (from SB -> gid 7), dest=10 (gets Int local 0 -> gid 0)
    // Inst 1 (Float): src=10 (NOT ready -> resolved via intra-batch shadow -> gid 0!), dest=30 (Float local 0 -> gid 44)
    let mut r0 = mk_rec(1, 1, InstCategory::IntAluRr);
    r0.num_srcs = 1;
    r0.phys_src_reg[0] = mk_phys(20);
    r0.src_ready[0] = false;
    r0.num_dests = 1;
    r0.phys_dest_reg[0] = mk_phys(10);

    let mut r1 = mk_rec(2, 2, InstCategory::FpuRr);
    r1.num_srcs = 1;
    r1.phys_src_reg[0] = mk_phys(10);
    r1.src_ready[0] = false;
    r1.num_dests = 1;
    r1.phys_dest_reg[0] = mk_phys(30);

    let mut req = RENAME_TO_IEW_REQ_EMPTY;
    req.size = 2;
    req.valid[0] = true;
    req.insts[0] = r0;
    req.valid[1] = true;
    req.insts[1] = r1;

    let rn = h.rename_in.clone();
    h.sim.tick_with(|| rn.call(req));
    h.sim.tick();

    // Cluster batches: 1 Int, 1 Float.
    assert_eq!(h.iqs[CLUSTER_INT].borrow().len, 1);
    assert_eq!(h.iqs[CLUSTER_FLOAT].borrow().len, 1);
    // SB set_producer: (10, CLUSTER_BASE_INT+0) and (30, CLUSTER_BASE_FLOAT+0).
    let sets = h.sb_sets();
    assert!(sets.contains(&(10, CLUSTER_BASE_INT)));
    assert!(sets.contains(&(30, CLUSTER_BASE_FLOAT)));
    // Dependencies: Inst 0 depends on gid=7; Inst 1 depends on Inst 0 (gid=0 via intra-batch shadow)!
    let deps = h.deps();
    assert!(deps.iter().any(|d| d.producer_gid == 7
        && d.consumer_gid == CLUSTER_BASE_INT
        && d.src_idx == 0
        && d.producer_seqnum.probe_value() == 0
        && d.producer_tag == nova::cl::types::ROB_TAG_NONE));
    assert!(deps.iter().any(|d| d.producer_gid == CLUSTER_BASE_INT
        && d.consumer_gid == CLUSTER_BASE_FLOAT
        && d.src_idx == 0
        && d.producer_seqnum.probe_value() == 1
        && d.producer_tag == nova::cl::types::pure::rob_tag_pack(0, 1)));
}

#[test]
fn test_adr0041_fence_aq_load_and_p5_malformed_mem_size() {
    let mut h = Harness::new(None);
    // 1. FENCE -> allocates 1 SQ barrier placeholder (is_fence_store=true, barrier=true).
    let rfence = mk_rec(1, 1, InstCategory::SystemFence);
    // 2. Plain acquire load (mem_size=4) -> allocates SQ barrier placeholder + LQ entry carrying sq_idx!
    let mut raq = mk_rec(2, 2, InstCategory::LsuIntLoad);
    raq.is_load = true;
    raq.is_acquire = true;
    raq.mem_size = 4;
    raq.num_dests = 1;
    raq.phys_dest_reg[0] = mk_phys(12);
    // 3. Malformed load (mem_size=0) -> skips LSQ insert, stamps FAULT_ILLEGAL_INSTRUCTION!
    let mut rbad = mk_rec(3, 3, InstCategory::LsuIntLoad);
    rbad.is_load = true;
    rbad.mem_size = 0;
    rbad.static_opcode = 0xDEAD_BEEF;

    let mut req = RENAME_TO_IEW_REQ_EMPTY;
    req.size = 3;
    req.valid[0] = true;
    req.insts[0] = rfence;
    req.valid[1] = true;
    req.insts[1] = raq;
    req.valid[2] = true;
    req.insts[2] = rbad;

    let rn = h.rename_in.clone();
    h.sim.tick_with(|| rn.call(req));
    h.sim.tick();

    // 2 SQ placeholders (fence + aq load), 1 LQ entry (aq load only; malformed skipped LSQ!).
    assert_eq!(h.lsq.borrow().store_len, 2);
    assert!(h.lsq.borrow().stores[0].is_fence_store && h.lsq.borrow().stores[0].barrier);
    assert!(h.lsq.borrow().stores[1].is_fence_store && h.lsq.borrow().stores[1].barrier);
    assert_eq!(h.lsq.borrow().load_len, 1);
    assert_eq!(h.lsq.borrow().loads[0].sq_idx, Some(1));

    // Malformed load reached MemIQ with fault=2 and fault_addr=0xDEAD_BEEF.
    let mb = h.iqs[CLUSTER_MEM].borrow().batches[0];
    assert_eq!(mb.count, 2);
    assert_eq!(mb.reqs[1].inst.fault, FAULT_ILLEGAL_INSTRUCTION);
    assert_eq!(mb.reqs[1].inst.fault_addr, 0xDEAD_BEEF);
}

#[test]
fn test_p7_d4_squash_drain_fsm_blocking_seed_and_fst_trace() {
    let mut h = Harness::new(Some(42));
    // Block IntIQ (free=0) so two instructions buffer in Dispatch FIFO and FSM enters FSM_BLOCKED.
    h.iqs[CLUSTER_INT].borrow_mut().free = 0;

    let r1 = mk_rec(10, 5, InstCategory::IntAluRr);
    let r2 = mk_rec(11, 12, InstCategory::IntAluRr);
    let mut req = RENAME_TO_IEW_REQ_EMPTY;
    req.size = 2;
    req.valid[0] = true;
    req.insts[0] = r1;
    req.valid[1] = true;
    req.insts[1] = r2;

    let rn = h.rename_in.clone();
    h.sim.tick_with(|| rn.call(req));
    h.sim.tick();
    assert_eq!(h.dut.borrow().state_fifo_len[0], 2);
    assert_eq!(h.dut.borrow().state_fsm[0], FSM_BLOCKED);

    // Squash with boundary_pos=8: keeps alloc_no=5, drops alloc_no=12, FSM -> FSM_RUNNING!
    let sq = h.squash_in.clone();
    h.sim.tick_with(|| {
        sq.call(DispatchSquashReq {
            tid: 0,
            seqnum: ProbeVal::new(10),
            boundary_pos: 8,
        })
    });
    h.sim.tick();
    assert_eq!(h.dut.borrow().state_fifo_len[0], 1);
    assert_eq!(h.dut.borrow().state_fifos[0][0].seqnum.probe_value(), 10);
    assert_eq!(h.dut.borrow().state_fsm[0], FSM_RUNNING);

    // Unblock IntIQ -> remaining correct-path instruction dispatches!
    h.iqs[CLUSTER_INT].borrow_mut().free = 16;
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.dut.borrow().state_fifo_len[0], 0);
    assert_eq!(h.iqs[CLUSTER_INT].borrow().len, 1);

    // Reset + FST trace smoke.
    let path = std::env::temp_dir().join("nova_dispatch_trace.fst");
    h.sim.trace_fst(&path).expect("trace starts");
    h.sim.tick_reset();
    assert_eq!(h.dut.borrow().state_fifo_len[0], 0);
    h.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
    let _ = &h.bc;
}

#[test]
fn test_c14_dispatch_mem_min_two_slots_store_cap_and_intrabatch_raw_refresh() {
    let mut h = Harness::new(None);

    // 1. Memory batch requires at least 2 free slots at its start (even for a 1-slot load).
    h.iqs[CLUSTER_MEM].borrow_mut().free = 1;
    let mut ld = mk_rec(100, 100, InstCategory::LsuIntLoad);
    ld.is_load = true;
    ld.mem_size = 8;
    ld.num_dests = 1;
    ld.phys_dest_reg[0] = mk_phys(20);
    let mut req1 = RENAME_TO_IEW_REQ_EMPTY;
    req1.valid[0] = true;
    req1.insts[0] = ld;
    req1.size = 1;
    let rn = h.rename_in.clone();
    h.sim.tick_with(|| rn.call(req1));
    h.sim.tick();
    assert_eq!(h.iqs[CLUSTER_MEM].borrow().len, 0, "mem batch must block when free < 2");
    assert_eq!(h.dut.borrow().state_fsm[0], FSM_BLOCKED);

    // Raise free to 2 -> load dispatches.
    h.iqs[CLUSTER_MEM].borrow_mut().free = 2;
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.iqs[CLUSTER_MEM].borrow().len, 1);

    // 2. Intra-batch RAW readiness refresh: older producer writes flat_index 42,
    // younger consumer arrives with stale src_ready[0] = true -> Dispatch must clear ready_src_idx[0].
    let mut p_prod = mk_rec(200, 200, InstCategory::IntAluRr);
    p_prod.num_dests = 1;
    p_prod.phys_dest_reg[0] = mk_phys(42);
    let mut p_cons = mk_rec(201, 201, InstCategory::IntAluRr);
    p_cons.num_srcs = 1;
    p_cons.phys_src_reg[0] = mk_phys(42);
    p_cons.src_ready[0] = true;
    p_cons.num_dests = 1;
    p_cons.phys_dest_reg[0] = mk_phys(43);
    let mut req2 = RENAME_TO_IEW_REQ_EMPTY;
    req2.valid[0] = true;
    req2.insts[0] = p_prod;
    req2.valid[1] = true;
    req2.insts[1] = p_cons;
    req2.size = 2;
    h.sim.tick_with(|| rn.call(req2));
    h.sim.tick();
    h.sim.tick();
    let ib_len = h.iqs[CLUSTER_INT].borrow().len;
    assert!(ib_len >= 1);
    let last_batch = h.iqs[CLUSTER_INT].borrow().batches[ib_len - 1];
    assert_eq!(last_batch.count, 2);
    assert!(
        !last_batch.reqs[1].ready_src_idx[0] && !last_batch.reqs[1].insert_ready_bits[0],
        "intra-batch producer must override stale Rename readiness"
    );
}

fn mk_vec_rec(seqnum: u64, is_load: bool) -> RenameInstRecord {
    let cat = if is_load {
        InstCategory::VecLsuUnitStrideLoad
    } else {
        InstCategory::VecLsuUnitStrideStore
    };
    let mut r = mk_rec(seqnum, seqnum as i64, cat);
    r.is_load = is_load;
    r.is_store = !is_load;
    r.mem_size = 4;
    r.vec_uop.isvec = true;
    r.vec_uop.ns_ls_elem = 2;
    r.vec_uop.vl = 4;
    r.vec_uop.sew = 32;
    r.vec_uop.eew = 32;
    r.vec_uop_count = 1;
    if is_load {
        r.num_dests = 1;
        r.phys_dest_reg[0] = mk_phys(20 + seqnum as usize);
    }
    r
}

#[test]
fn test_vec_accept_budget_shared_load_store_one_per_cycle() {
    // VectorLSQ §1.1 / Block §2.3: accept_vec_uop <= VLoadPorts (=1)
    // per cycle, shared by vector load and store uops. Dispatch is
    // the producer: a second vector uop in the same dispatch batch
    // must be held in the dispatch FIFO (FSM_BLOCKED), not inserted
    // into the LSQ in the same cycle. Load+store mix, both orders.
    for first_is_load in [true, false] {
        let mut h = Harness::new(None);
        let recs = [
            mk_vec_rec(1, first_is_load),
            mk_vec_rec(2, !first_is_load),
            mk_vec_rec(3, first_is_load),
            mk_rec(4, 4, InstCategory::IntAluRr),
        ];
        let mut req = RENAME_TO_IEW_REQ_EMPTY;
        req.size = 4;
        for i in 0..4 {
            req.valid[i] = true;
            req.insts[i] = recs[i];
        }
        let rn = h.rename_in.clone();
        h.sim.tick_with(|| rn.call(req));

        // Cycle 1: exactly one vector uop inserts; the other two
        // vector uops and the scalar behind them stay queued.
        h.sim.tick();
        assert_eq!(
            h.lsq.borrow().load_len + h.lsq.borrow().store_len,
            1,
            "first_is_load={first_is_load}: one vec accept per dispatch cycle"
        );
        assert_eq!(h.dut.borrow().state_fifo_len[0], 3);
        assert_eq!(h.dut.borrow().state_fsm[0], FSM_BLOCKED);
        assert_eq!(h.iqs[CLUSTER_MEM].borrow().len, 1);
        assert_eq!(h.iqs[CLUSTER_MEM].borrow().batches[0].count, 1);
        assert_eq!(h.iqs[CLUSTER_INT].borrow().len, 0);

        // Cycle 2: the held opposite-direction vector uop inserts
        // alone (budget is shared, not per direction).
        h.sim.tick();
        assert_eq!(h.lsq.borrow().load_len, 1);
        assert_eq!(h.lsq.borrow().store_len, 1);
        assert_eq!(h.dut.borrow().state_fifo_len[0], 2);
        assert_eq!(h.iqs[CLUSTER_INT].borrow().len, 0);

        // Cycle 3: third vector uop inserts; the scalar behind it
        // dispatches in the same cycle (budget binds vec uops only).
        h.sim.tick();
        assert_eq!(h.lsq.borrow().load_len + h.lsq.borrow().store_len, 3);
        assert_eq!(h.dut.borrow().state_fifo_len[0], 0);
        assert_eq!(h.iqs[CLUSTER_INT].borrow().len, 1);
        // Insert order is program order in each direction queue.
        let load_seq = h.lsq.borrow().loads[0].seqnum.probe_value();
        let store_seq = h.lsq.borrow().stores[0].seqnum.probe_value();
        assert_eq!(load_seq, if first_is_load { 1 } else { 2 });
        assert_eq!(store_seq, if first_is_load { 2 } else { 1 });
    }
}
