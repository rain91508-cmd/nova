//! Block-level tests for WriteBack, converted from
//! `o3-block-tests/WriteBack/` (`test_write_back_cl.py`,
//! `test_write_back_cl_adr0033_primary.py`, `test_write_back_adr0057.py`).

use nova::cl::params::{
    FLAT_INDEX_BASE_FFLAGS, ISSUE_WIDTH_BRANCH, MAX_DEST_REGS, MAX_WIDTH, NUM_RENAMEABLE_CLASSES,
    WRITEBACK_WIDTH_CC, WRITEBACK_WIDTH_CONTROL, WRITEBACK_WIDTH_FFLAGS, WRITEBACK_WIDTH_FLOAT,
    WRITEBACK_WIDTH_INT, WRITEBACK_WIDTH_MAT, WRITEBACK_WIDTH_VEC, WRITEBACK_WIDTH_VEC_ELEM,
    WRITEBACK_WIDTH_VEC_PRED, WRITE_PORTS_CC, WRITE_PORTS_FFLAGS, WRITE_PORTS_FLOAT,
    WRITE_PORTS_INT, WRITE_PORTS_MAT, WRITE_PORTS_VEC, WRITE_PORTS_VEC_ELEM, WRITE_PORTS_VEC_PRED,
};
use nova::cl::types::{
    FUCompleteBundle, FUDestResult, FaultInfo, LSQExecuteRespBundle, WBFaultEvent,
    WBMispredictEvent, WBReportQuery, WBResolveEvent, WBToROBUpdate,
};
use nova::cl::write_back::{pure as wb_pure, WbSquashReq, WriteBack};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim, ProbeVal};

// ---- Testbench capture sinks ----

#[cl_component]
struct ScalarRfSink {
    #[pending(vis = bypass)]
    in_batch: PendingBatch<(usize, usize, u64), 32>,
    #[state(default = 0)]
    pub count: usize,
    #[state(default = [(0, 0, 0); 64])]
    pub log: [(usize, usize, u64); 64],
}

impl ScalarRfSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl ScalarRfSink {
    #[callee(family, vis = bypass)]
    pub fn recv(&mut self, port: usize, flat: usize, val: u64) {
        self.in_batch.push((port, flat, val));
    }

    #[commit]
    pub fn commit(&mut self) {
        for item in self.in_batch.drain() {
            if self.count < 64 {
                self.log[self.count] = item;
                self.count += 1;
            }
        }
    }
}

#[cl_component]
struct WideRfSink {
    #[pending(vis = bypass)]
    in_batch: PendingBatch<(usize, usize, u128), 32>,
    #[state(default = 0)]
    pub count: usize,
    #[state(default = [(0, 0, 0); 64])]
    pub log: [(usize, usize, u128); 64],
}

impl WideRfSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl WideRfSink {
    #[callee(family, vis = bypass)]
    pub fn recv(&mut self, port: usize, flat: usize, val: u128) {
        self.in_batch.push((port, flat, val));
    }

    #[commit]
    pub fn commit(&mut self) {
        for item in self.in_batch.drain() {
            if self.count < 64 {
                self.log[self.count] = item;
                self.count += 1;
            }
        }
    }
}

#[cl_component]
struct FflagsSink {
    #[pending(vis = bypass)]
    in_batch: PendingBatch<(usize, u8), 16>,
    #[state(default = 0)]
    pub count: usize,
    #[state(default = [(0, 0); 32])]
    pub log: [(usize, u8); 32],
}

impl FflagsSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl FflagsSink {
    #[callee(family, vis = bypass)]
    pub fn recv(&mut self, _port: usize, flat: usize, val: u8) {
        self.in_batch.push((flat, val));
    }

    #[commit]
    pub fn commit(&mut self) {
        for item in self.in_batch.drain() {
            if self.count < 32 {
                self.log[self.count] = item;
                self.count += 1;
            }
        }
    }
}

#[cl_component]
struct CsrWriteSink {
    #[pending(vis = bypass)]
    in_batch: PendingBatch<(usize, u32, u64), 16>,
    #[state(default = 0)]
    pub count: usize,
    #[state(default = [(0, 0, 0); 32])]
    pub log: [(usize, u32, u64); 32],
}

impl CsrWriteSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl CsrWriteSink {
    #[callee(vis = bypass)]
    pub fn recv(&mut self, tid: usize, csr_num: u32, val: u64) {
        self.in_batch.push((tid, csr_num, val));
    }

    #[commit]
    pub fn commit(&mut self) {
        for item in self.in_batch.drain() {
            if self.count < 32 {
                self.log[self.count] = item;
                self.count += 1;
            }
        }
    }
}

#[cl_component]
struct ControlSink {
    #[pending(vis = bypass)]
    mispredict_in: PendingBatch<WBMispredictEvent, 16>,
    #[pending(vis = bypass)]
    resolve_in: PendingBatch<WBResolveEvent, 16>,
    #[pending(vis = bypass)]
    fault_in: PendingBatch<WBFaultEvent, 16>,
    #[state(default = 0)]
    pub mispredict_count: usize,
    #[state(default = [WBMispredictEvent { seqnum: ProbeVal::new(0), tid: 0, actual_target: 0, branch_taken: false, rob_idx: 0, rob_gen: 0, sre_id: None }; 16])]
    pub mispredicts: [WBMispredictEvent; 16],
    #[state(default = 0)]
    pub resolve_count: usize,
    #[state(default = [WBResolveEvent { seqnum: ProbeVal::new(0), tid: 0, rob_idx: 0, rob_gen: 0, taken: false, target: 0, mispredict: false }; 16])]
    pub resolves: [WBResolveEvent; 16],
    #[state(default = 0)]
    pub fault_count: usize,
    #[state(default = [WBFaultEvent { seqnum: ProbeVal::new(0), tid: 0, fault_type: 0 }; 16])]
    pub faults: [WBFaultEvent; 16],
    #[state(default = true)]
    pub report_gate_allow: bool,
}

impl ControlSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl ControlSink {
    #[callee]
    pub fn query_gate(&self, _q: WBReportQuery) -> bool {
        self.report_gate_allow
    }

    #[callee(vis = bypass)]
    pub fn recv_mispredict(&mut self, ev: WBMispredictEvent) {
        self.mispredict_in.push(ev);
    }

    #[callee(vis = bypass)]
    pub fn recv_resolve(&mut self, ev: WBResolveEvent) {
        self.resolve_in.push(ev);
    }

    #[callee(vis = bypass)]
    pub fn recv_fault(&mut self, ev: WBFaultEvent) {
        self.fault_in.push(ev);
    }

    #[commit]
    pub fn commit(&mut self) {
        for e in self.mispredict_in.drain() {
            if self.mispredict_count < 16 {
                self.mispredicts[self.mispredict_count] = e;
                self.mispredict_count += 1;
            }
        }
        for e in self.resolve_in.drain() {
            if self.resolve_count < 16 {
                self.resolves[self.resolve_count] = e;
                self.resolve_count += 1;
            }
        }
        for e in self.fault_in.drain() {
            if self.fault_count < 16 {
                self.faults[self.fault_count] = e;
                self.fault_count += 1;
            }
        }
    }
}

#[cl_component]
struct RobSink<const MAX_W: usize = MAX_WIDTH> {
    #[pending(vis = bypass)]
    in_batch: PendingBatch<WBToROBUpdate<MAX_W, MAX_DEST_REGS>, 8>,
    #[state(default = 0)]
    pub count: usize,
    #[state(default = [0; 16])]
    pub sizes: [usize; 16],
    #[state(default = [ProbeVal::new(0); 16])]
    pub first_seqnum: [ProbeVal<u64>; 16],
    #[state(default = [false; 16])]
    pub first_completed: [bool; 16],
    #[state(default = [false; 16])]
    pub first_can_commit: [bool; 16],
    #[state(default = [false; 16])]
    pub first_fault_valid: [bool; 16],
    #[state(default = [0; 16])]
    pub first_fault_code: [u64; 16],
    #[state(default = [0; 16])]
    pub first_fault_addr: [u64; 16],
}

impl<const MAX_W: usize> RobSink<MAX_W> {
    fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl<const MAX_W: usize> RobSink<MAX_W> {
    #[callee(vis = bypass)]
    pub fn recv(&mut self, upd: WBToROBUpdate<MAX_W, MAX_DEST_REGS>) {
        self.in_batch.push(upd);
    }

    #[commit]
    pub fn commit(&mut self) {
        for u in self.in_batch.drain() {
            if self.count < 16 {
                let c = self.count;
                self.sizes[c] = u.size;
                self.first_seqnum[c] = u.seqnum[0];
                self.first_completed[c] = u.set_completed[0];
                self.first_can_commit[c] = u.set_can_commit[0];
                self.first_fault_valid[c] = u.fault[0].fault_valid;
                self.first_fault_code[c] = u.fault[0].fault_code;
                self.first_fault_addr[c] = u.fault[0].fault_addr;
                self.count += 1;
            }
        }
    }
}

#[derive(Clone)]
struct Io {
    fu_complete: Caller<FUCompleteBundle<MAX_DEST_REGS>, ()>,
    lsq_execute_resp: Caller<LSQExecuteRespBundle<MAX_DEST_REGS>, ()>,
    direct_complete: Caller<FUCompleteBundle<MAX_DEST_REGS>, ()>,
    ro_inst_issued: Caller<usize, ()>,
    ic_squash: Caller<WbSquashReq, ()>,
    ic_rob_squash_hold: Caller<(usize, bool), ()>,
    bypass_query: Caller<usize, (bool, u128)>,
}

struct Harness<const MAX_W: usize = MAX_WIDTH> {
    sim: Sim,
    dut: CompHandle<WriteBack<MAX_W, 1>>,
    rf_int: CompHandle<ScalarRfSink>,
    rf_float: CompHandle<ScalarRfSink>,
    fflags_sink: CompHandle<FflagsSink>,
    csr_sink: CompHandle<CsrWriteSink>,
    ctrl_sink: CompHandle<ControlSink>,
    rob_sink: CompHandle<RobSink<MAX_W>>,
    io: Io,
}

impl<const MAX_W: usize> Harness<MAX_W> {
    fn with_cfg(
        wb_widths: [usize; NUM_RENAMEABLE_CLASSES],
        write_ports: [usize; NUM_RENAMEABLE_CLASSES],
        seed: Option<u64>,
    ) -> Self {
        type Wb<const W: usize> = WriteBack<W, 1>;
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let dut = sim.add_named(
            "wb",
            Wb::<MAX_W>::construct(
                wb_widths,
                write_ports,
                ISSUE_WIDTH_BRANCH,
                WRITEBACK_WIDTH_CONTROL,
            ),
        );
        let rf_int = sim.add_named("rf_int", ScalarRfSink::construct());
        let rf_float = sim.add_named("rf_float", ScalarRfSink::construct());
        let rf_vec = sim.add_named("rf_vec", WideRfSink::construct());
        let rf_vecelem = sim.add_named("rf_vecelem", ScalarRfSink::construct());
        let rf_vecpred = sim.add_named("rf_vecpred", ScalarRfSink::construct());
        let rf_mat = sim.add_named("rf_mat", WideRfSink::construct());
        let rf_cc = sim.add_named("rf_cc", ScalarRfSink::construct());
        let fflags_sink = sim.add_named("fflags", FflagsSink::construct());
        let csr_sink = sim.add_named("csr", CsrWriteSink::construct());
        let ctrl_sink = sim.add_named("ctrl", ControlSink::construct());
        let rob_sink = sim.add_named("rob", RobSink::<MAX_W>::construct());

        {
            let mut d = dut.borrow_mut();
            for (w, c) in d.rf_write_int.iter_mut().enumerate() {
                bind(c, &rf_int, ScalarRfSink::recv_ref(w));
            }
            for (w, c) in d.rf_write_float.iter_mut().enumerate() {
                bind(c, &rf_float, ScalarRfSink::recv_ref(w));
            }
            for (w, c) in d.rf_write_vec.iter_mut().enumerate() {
                bind(c, &rf_vec, WideRfSink::recv_ref(w));
            }
            for (w, c) in d.rf_write_vecelem.iter_mut().enumerate() {
                bind(c, &rf_vecelem, ScalarRfSink::recv_ref(w));
            }
            for (w, c) in d.rf_write_vecpred.iter_mut().enumerate() {
                bind(c, &rf_vecpred, ScalarRfSink::recv_ref(w));
            }
            for (w, c) in d.rf_write_mat.iter_mut().enumerate() {
                bind(c, &rf_mat, WideRfSink::recv_ref(w));
            }
            for (w, c) in d.rf_write_cc.iter_mut().enumerate() {
                bind(c, &rf_cc, ScalarRfSink::recv_ref(w));
            }
            for (w, c) in d.fflags_write.iter_mut().enumerate() {
                bind(c, &fflags_sink, FflagsSink::recv_ref(w));
            }
            bind(&mut d.wb_csr_write, &csr_sink, CsrWriteSink::recv_ref());
            bind(
                &mut d.wb_mispredict_handler,
                &ctrl_sink,
                ControlSink::recv_mispredict_ref(),
            );
            bind(
                &mut d.wb_resolve_handler,
                &ctrl_sink,
                ControlSink::recv_resolve_ref(),
            );
            bind(
                &mut d.wb_report_query,
                &ctrl_sink,
                ControlSink::query_gate_ref(),
            );
            bind(&mut d.wb_fault, &ctrl_sink, ControlSink::recv_fault_ref());
            bind(&mut d.wb_rob_update, &rob_sink, RobSink::<MAX_W>::recv_ref());
        }

        let mut io = Io {
            fu_complete: Caller::unbound(),
            lsq_execute_resp: Caller::unbound(),
            direct_complete: Caller::unbound(),
            ro_inst_issued: Caller::unbound(),
            ic_squash: Caller::unbound(),
            ic_rob_squash_hold: Caller::unbound(),
            bypass_query: Caller::unbound(),
        };
        bind(&mut io.fu_complete, &dut, Wb::<MAX_W>::fu_complete_ref());
        bind(
            &mut io.lsq_execute_resp,
            &dut,
            Wb::<MAX_W>::lsq_execute_resp_ref(),
        );
        bind(
            &mut io.direct_complete,
            &dut,
            Wb::<MAX_W>::direct_complete_ref(0),
        );
        bind(
            &mut io.ro_inst_issued,
            &dut,
            Wb::<MAX_W>::ro_inst_issued_ref(0),
        );
        bind(&mut io.ic_squash, &dut, Wb::<MAX_W>::ic_squash_ref());
        bind(
            &mut io.ic_rob_squash_hold,
            &dut,
            Wb::<MAX_W>::ic_rob_squash_hold_ref(),
        );
        bind(&mut io.bypass_query, &dut, Wb::<MAX_W>::bypass_query_ref(0));

        sim.declare_external(&io.fu_complete);
        sim.declare_external(&io.lsq_execute_resp);
        sim.declare_external(&io.direct_complete);
        sim.declare_external(&io.ro_inst_issued);
        sim.declare_external(&io.ic_squash);
        sim.declare_external(&io.ic_rob_squash_hold);
        sim.declare_external(&io.bypass_query);
        sim.elaborate().expect("elaborate WriteBack");

        Harness {
            sim,
            dut,
            rf_int,
            rf_float,
            fflags_sink,
            csr_sink,
            ctrl_sink,
            rob_sink,
            io,
        }
    }

    fn new(seed: Option<u64>) -> Self {
        Self::with_cfg(
            [
                WRITEBACK_WIDTH_INT,
                WRITEBACK_WIDTH_FLOAT,
                WRITEBACK_WIDTH_VEC,
                WRITEBACK_WIDTH_VEC_ELEM,
                WRITEBACK_WIDTH_VEC_PRED,
                WRITEBACK_WIDTH_MAT,
                WRITEBACK_WIDTH_CC,
                WRITEBACK_WIDTH_FFLAGS,
            ],
            [
                WRITE_PORTS_INT,
                WRITE_PORTS_FLOAT,
                WRITE_PORTS_VEC,
                WRITE_PORTS_VEC_ELEM,
                WRITE_PORTS_VEC_PRED,
                WRITE_PORTS_MAT,
                WRITE_PORTS_CC,
                WRITE_PORTS_FFLAGS,
            ],
            seed,
        )
    }

    fn cycle(&mut self, f: impl FnOnce(&Io)) {
        let io = self.io.clone();
        let mut f = Some(f);
        self.sim.tick_with(|| {
            if let Some(f) = f.take() {
                f(&io);
            }
        });
    }

    fn tick(&mut self) {
        self.sim.tick();
    }

    fn tick_reset(&mut self) {
        self.sim.tick_reset();
    }

    fn int_writes(&self) -> Vec<(usize, usize, u64)> {
        let b = self.rf_int.borrow();
        (0..b.count).map(|i| b.log[i]).collect()
    }

    fn float_writes(&self) -> Vec<(usize, usize, u64)> {
        let b = self.rf_float.borrow();
        (0..b.count).map(|i| b.log[i]).collect()
    }

    fn all_rf_writes(&self) -> Vec<(usize, u64)> {
        let mut v: Vec<(usize, u64)> = self
            .int_writes()
            .into_iter()
            .map(|(_, f, d)| (f, d))
            .collect();
        v.extend(self.float_writes().into_iter().map(|(_, f, d)| (f, d)));
        v
    }
}

fn make_wb() -> Harness<MAX_WIDTH> {
    Harness::new(None)
}

fn mk_bundle(seqnum: u64, dests: &[usize], data0: u128) -> FUCompleteBundle<MAX_DEST_REGS> {
    let mut b = FUCompleteBundle::default();
    b.valid = true;
    b.seqnum = ProbeVal::new(seqnum);
    b.alloc_no = seqnum;
    b.dest_count = dests.len();
    for (d, &flat) in dests.iter().enumerate() {
        b.wbinfo.dest_phys_reg[d] = flat;
        b.result_data[d] = FUDestResult {
            valid: true,
            data: data0 + d as u128,
        };
    }
    b
}

// ---- TestReset & TestFuComplete & TestProcessing ----

#[test]
fn test_after_reset_all_slots_empty() {
    let dut = make_wb();
    let b = dut.dut.borrow();
    assert_eq!(b.next_slot, 0);
    assert!(b.completion_buf.iter().all(|e| !e.valid));
}

#[test]
fn test_fu_complete_buffers_into_pending() {
    let mut dut = make_wb();
    dut.cycle(|io| io.fu_complete.call(mk_bundle(42, &[7], 100)));
    dut.tick();
    let b = dut.dut.borrow();
    assert!(b.completion_buf[0].valid);
    assert_eq!(b.completion_buf[0].seqnum.probe_value(), 42);
    assert_eq!(b.completion_buf[0].result_data[0].data, 100);
}

#[test]
fn test_multiple_completions_buffered() {
    let mut dut = make_wb();
    dut.cycle(|io| {
        io.fu_complete.call(mk_bundle(1, &[1], 10));
        io.fu_complete.call(mk_bundle(2, &[2], 20));
    });
    dut.tick();
    let b = dut.dut.borrow();
    assert_eq!(b.completion_buf[0].seqnum.probe_value(), 1);
    assert_eq!(b.completion_buf[1].seqnum.probe_value(), 2);
}

#[test]
fn test_process_marks_processed_and_clears() {
    let mut dut = make_wb();
    dut.cycle(|io| io.fu_complete.call(mk_bundle(42, &[7], 100)));
    assert!(!dut.dut.borrow().completion_processed[0]);
    dut.tick(); // COMMIT inserts -> ONCE processes
    dut.tick(); // COMMIT marks processed + clears slot
    assert!(dut.dut.borrow().completion_processed[0]);
    assert!(!dut.dut.borrow().completion_buf[0].valid);
}

#[test]
fn test_squashed_marks_slot_processed() {
    let mut dut = make_wb();
    let mut b = mk_bundle(99, &[], 0);
    b.squashed = true;
    dut.cycle(|io| io.fu_complete.call(b));
    dut.tick();
    dut.tick();
    assert!(dut.dut.borrow().completion_processed[0]);
}

// ---- TestInFlightCounter & Squash ----

#[test]
fn test_in_flight_counter_issue_and_complete() {
    let mut dut = make_wb();
    dut.cycle(|io| {
        io.ro_inst_issued.call(0);
        io.ro_inst_issued.call(0);
    });
    dut.tick();
    assert_eq!(dut.dut.borrow().in_flight_count[0], 2);
    dut.cycle(|io| io.fu_complete.call(mk_bundle(10, &[], 0)));
    dut.tick();
    assert_eq!(dut.dut.borrow().in_flight_count[0], 1);
}

#[test]
fn test_seqnum_above_boundary_skips_rf_write() {
    let mut dut = make_wb();
    dut.cycle(|io| {
        io.ro_inst_issued.call(0);
        io.ic_squash.call(WbSquashReq {
            tid: 0,
            seqnum: ProbeVal::new(50),
            max_seqnum: ProbeVal::new(10_000),
            boundary_pos: Some(50),
            max_sn_pos: Some(10_000),
        });
    });
    dut.tick();
    assert_eq!(dut.dut.borrow().squash_boundary[0].probe_value(), 50);
    dut.cycle(|io| io.fu_complete.call(mk_bundle(60, &[7], 100)));
    dut.tick();
    dut.tick();
    assert!(dut.all_rf_writes().is_empty());
}

#[test]
fn test_boundary_cleared_after_all_inflight_drained() {
    let mut dut = make_wb();
    dut.cycle(|io| {
        io.ro_inst_issued.call(0);
        io.ic_squash.call(WbSquashReq {
            tid: 0,
            seqnum: ProbeVal::new(5),
            max_seqnum: ProbeVal::new(10_000),
            boundary_pos: Some(5),
            max_sn_pos: Some(10_000),
        });
    });
    dut.tick();
    assert_eq!(dut.dut.borrow().in_flight_count[0], 1);
    assert_eq!(dut.dut.borrow().squash_boundary[0].probe_value(), 5);

    dut.cycle(|io| io.fu_complete.call(mk_bundle(10, &[], 0)));
    dut.tick(); // counter->0, bundle in buf (not yet cleared)
    assert_eq!(dut.dut.borrow().in_flight_count[0], 0);
    assert_eq!(dut.dut.borrow().squash_boundary[0].probe_value(), 5);

    dut.tick(); // processed slot cleared -> auto-clear boundary
    assert_eq!(dut.dut.borrow().squash_boundary[0].probe_value(), 0);
}

// ---- TestRfWrite, Crossbar, LSQ, DirectComplete, CSR, Branch, Fault, ROB ----

#[test]
fn test_multi_dest_different_classes_route_to_different_ports() {
    let mut dut = make_wb();
    dut.cycle(|io| io.fu_complete.call(mk_bundle(42, &[5, 257], 100)));
    dut.tick();
    dut.tick(); // sink commit
    assert_eq!(dut.int_writes(), vec![(0, 5, 100)]);
    assert_eq!(dut.float_writes(), vec![(0, 257, 101)]);
}

#[test]
fn test_two_int_dests_use_two_int_ports() {
    let mut dut = make_wb();
    dut.cycle(|io| {
        io.fu_complete.call(mk_bundle(1, &[5], 10));
        io.fu_complete.call(mk_bundle(2, &[10], 20));
    });
    dut.tick();
    dut.tick();
    assert_eq!(dut.int_writes(), vec![(0, 5, 10), (1, 10, 20)]);
}

#[test]
fn test_class_of_phys_reg_helper() {
    assert_eq!(wb_pure::class_of_phys_reg(0), Some(0));
    assert_eq!(wb_pure::class_of_phys_reg(255), Some(0));
    assert_eq!(wb_pure::class_of_phys_reg(256), Some(1));
    assert_eq!(wb_pure::class_of_phys_reg(511), Some(1));
    assert_eq!(wb_pure::class_of_phys_reg(512), Some(2));
    assert_eq!(wb_pure::class_of_phys_reg(768), Some(3));
    assert_eq!(wb_pure::class_of_phys_reg(800), Some(4));
    assert_eq!(wb_pure::class_of_phys_reg(832), Some(5));
}

#[test]
fn test_lsq_load_and_store_completions() {
    let mut dut = make_wb();
    let mut load = LSQExecuteRespBundle::default();
    load.valid = true;
    load.seqnum = ProbeVal::new(42);
    load.result = 0xDEAD;
    load.dest_count = 1;
    load.wbinfo.dest_phys_reg[0] = 7;

    let mut store = LSQExecuteRespBundle::default();
    store.valid = true;
    store.seqnum = ProbeVal::new(43);
    store.dest_count = 0;

    dut.cycle(|io| {
        io.lsq_execute_resp.call(load);
        io.lsq_execute_resp.call(store);
    });
    dut.tick();
    dut.tick();
    assert_eq!(dut.int_writes(), vec![(0, 7, 0xDEAD)]);
}

#[test]
fn test_lsq_backpressure_and_recovery() {
    let mut dut: Harness<2> = Harness::<2>::new(None);
    let mut b1 = LSQExecuteRespBundle::default();
    b1.valid = true;
    b1.seqnum = ProbeVal::new(1);
    let mut b2 = LSQExecuteRespBundle::default();
    b2.valid = true;
    b2.seqnum = ProbeVal::new(2);

    dut.cycle(|io| {
        assert!(io.lsq_execute_resp.rdy());
        io.lsq_execute_resp.call(b1);
        io.lsq_execute_resp.call(b2);
        assert!(!io.lsq_execute_resp.rdy());
    });
    dut.tick(); // inserted -> buf_used=2, processed
    dut.cycle(|io| {
        // COMMIT just cleared both processed slots -> buf_used=0 -> rdy true again!
        assert!(io.lsq_execute_resp.rdy());
    });
}

#[test]
fn test_direct_complete_writes_rf_and_decrements_counter() {
    let mut dut = make_wb();
    dut.cycle(|io| io.ro_inst_issued.call(0));
    dut.tick();
    assert_eq!(dut.dut.borrow().in_flight_count[0], 1);
    dut.cycle(|io| io.direct_complete.call(mk_bundle(42, &[7], 100)));
    dut.tick();
    dut.tick();
    assert_eq!(dut.dut.borrow().in_flight_count[0], 0);
    assert_eq!(dut.int_writes(), vec![(0, 7, 100)]);
}

#[test]
fn test_csr_write_uses_new_csr_val() {
    let mut dut = make_wb();
    let mut b = mk_bundle(42, &[7], 0xBEEF);
    b.wbinfo.csr_num = 0x305;
    b.wbinfo.csr_write_valid = true;
    b.wbinfo.new_csr_val = 0xCAFE;
    dut.cycle(|io| io.fu_complete.call(b));
    dut.tick();
    dut.tick();
    assert_eq!(dut.csr_sink.borrow().count, 1);
    assert_eq!(dut.csr_sink.borrow().log[0], (0, 0x305, 0xCAFE));
    assert_eq!(dut.int_writes(), vec![(0, 7, 0xBEEF)]);
}

#[test]
fn test_mispredict_and_fault_and_rob_tval_forwarding() {
    let mut dut = make_wb();
    let mut b1 = mk_bundle(42, &[], 0);
    b1.is_branch = true;
    b1.branch_taken = true;
    b1.branch_mispredict = true;
    b1.actual_target = 0x2000;
    dut.cycle(|io| io.fu_complete.call(b1));
    dut.tick();
    dut.tick();
    assert_eq!(dut.ctrl_sink.borrow().mispredict_count, 1);
    assert_eq!(dut.ctrl_sink.borrow().mispredicts[0].seqnum.probe_value(), 42);
    assert_eq!(dut.ctrl_sink.borrow().mispredicts[0].actual_target, 0x2000);
    assert_eq!(dut.ctrl_sink.borrow().resolve_count, 1);

    // F1 tval forwarding for FU fault (fault_type=2).
    let mut b2 = mk_bundle(43, &[], 0);
    b2.fault_detect = true;
    b2.fault_type = 2;
    b2.fault_info.fault_addr = 0x7444_5073;
    dut.cycle(|io| io.fu_complete.call(b2));
    dut.tick();
    dut.tick();
    assert_eq!(dut.ctrl_sink.borrow().fault_count, 1);
    assert_eq!(dut.ctrl_sink.borrow().faults[0].fault_type, 2);
    {
        let r = dut.rob_sink.borrow();
        assert_eq!(r.first_fault_code[1], 2);
        assert_eq!(r.first_fault_addr[1], 0x7444_5073);
    }

    // Return-target overloading stays when fault_type == 0.
    let mut b3 = mk_bundle(44, &[], 0);
    b3.fault_detect = true;
    b3.fault_type = 0;
    b3.actual_target = 0x8000_2000;
    dut.cycle(|io| io.fu_complete.call(b3));
    dut.tick();
    dut.tick();
    let r = dut.rob_sink.borrow();
    assert_eq!(r.first_fault_code[2], 0);
    assert_eq!(r.first_fault_addr[2], 0x8000_2000);
}

#[test]
fn test_fault_suppresses_state_writes_keeps_rob_and_fault() {
    let mut dut = make_wb();
    let mut b = mk_bundle(42, &[7], 0xBEEF);
    b.wbinfo.csr_num = 0x744;
    b.wbinfo.csr_write_valid = true;
    b.wbinfo.new_csr_val = 8;
    b.fault_detect = true;
    b.fault_type = 2;
    dut.cycle(|io| io.fu_complete.call(b));
    dut.tick();
    dut.tick();
    assert_eq!(dut.csr_sink.borrow().count, 0);
    assert!(dut.int_writes().is_empty());
    assert_eq!(dut.ctrl_sink.borrow().fault_count, 1);
    assert_eq!(dut.rob_sink.borrow().count, 1);
    assert!(dut.rob_sink.borrow().first_fault_valid[0]);

    // fcsr-family fault suppresses fflags_write too.
    let mut b_ff = mk_bundle(43, &[FLAT_INDEX_BASE_FFLAGS], 0x05);
    b_ff.wbinfo.csr_num = 0x001;
    b_ff.wbinfo.csr_write_valid = true;
    b_ff.fault_detect = true;
    b_ff.fault_type = 2;
    dut.cycle(|io| io.fu_complete.call(b_ff));
    dut.tick();
    dut.tick();
    assert_eq!(dut.fflags_sink.borrow().count, 0);

    // FaultInfo-only (LSQ) carrier also suppresses state writes.
    let mut b_lsq = mk_bundle(44, &[8], 0x1234);
    b_lsq.wbinfo.csr_num = 0x305;
    b_lsq.wbinfo.csr_write_valid = true;
    b_lsq.fault_info = FaultInfo {
        fault_valid: true,
        fault_code: 13,
        fault_addr: 0x1000,
        fault_addr2: 0,
        fault_inst: 0,
    };
    dut.cycle(|io| io.fu_complete.call(b_lsq));
    dut.tick();
    dut.tick();
    assert!(dut.int_writes().is_empty());
    assert_eq!(dut.csr_sink.borrow().count, 0);
}

// ---- ADR 0033 §10 Primary path: bypass_query CAM ----

#[test]
fn test_bypass_query_miss_hit_second_dest_and_squashed() {
    let mut dut = make_wb();
    dut.cycle(|io| assert_eq!(io.bypass_query.call(42), (false, 0)));

    let mut b = mk_bundle(1, &[5, 9], 200);
    b.result_data[1].data = 300;
    dut.cycle(|io| {
        io.fu_complete.call(b);
        // Same-cycle bypass sees pending_fu_inserts too!
        assert_eq!(io.bypass_query.call(5), (true, 200));
        assert_eq!(io.bypass_query.call(9), (true, 300));
        assert_eq!(io.bypass_query.call(99), (false, 0));
    });
    dut.cycle(|io| {
        // After COMMIT into completion_buf, bypass_query still hits.
        assert_eq!(io.bypass_query.call(5), (true, 200));
        assert_eq!(io.bypass_query.call(9), (true, 300));
    });

    // Squashed completion must NOT bypass.
    let mut b_sq = mk_bundle(2, &[10], 999);
    b_sq.squashed = true;
    dut.cycle(|io| {
        io.fu_complete.call(b_sq);
        assert_eq!(io.bypass_query.call(10), (false, 0));
    });
    dut.cycle(|io| assert_eq!(io.bypass_query.call(10), (false, 0)));
}

// ---- ADR-0057 directed tests (T-P1..T-P4, T-P7) ----

#[test]
fn test_tp1_each_class_drains_at_its_own_width() {
    let mut dut = Harness::<MAX_WIDTH>::with_cfg(
        [2, 1, 2, 2, 2, 2, 2, 2],
        [2, 1, 2, 2, 2, 2, 2, 2],
        None,
    );
    dut.cycle(|io| {
        for i in 0..3usize {
            io.fu_complete.call(mk_bundle(1 + i as u64, &[10 + i], 100));
        }
        for i in 0..2usize {
            io.fu_complete.call(mk_bundle(4 + i as u64, &[266 + i], 100));
        }
    });
    dut.tick(); // inserts committed, pass 1 fires 2 Int + 1 Float
    dut.tick(); // sink commits pass 1; pass 2 fires remaining 1 Int + 1 Float
    assert_eq!(dut.int_writes().len(), 2);
    assert_eq!(dut.float_writes().len(), 1);
    dut.tick(); // sink commits pass 2
    assert_eq!(dut.int_writes().len(), 3);
    assert_eq!(dut.float_writes().len(), 2);
}

#[test]
fn test_tp2_multi_class_bundle_defers_whole() {
    let mut dut = Harness::<MAX_WIDTH>::with_cfg(
        [1, 1, 2, 2, 2, 2, 2, 2],
        [1, 1, 2, 2, 2, 2, 2, 2],
        None,
    );
    dut.cycle(|io| {
        io.fu_complete.call(mk_bundle(1, &[10], 100));
        io.fu_complete.call(mk_bundle(2, &[11, 266], 100));
    });
    dut.tick(); // pass 1: only bundle 1 writes; dual bundle deferred whole
    dut.tick(); // sink commits pass 1; pass 2 writes dual bundle
    assert_eq!(dut.all_rf_writes(), vec![(10, 100)]);
    dut.tick(); // sink commits pass 2
    let w = dut.all_rf_writes();
    assert!(w.contains(&(11, 100)));
    assert!(w.contains(&(266, 101)));
}

#[test]
fn test_tp3_dest_less_bundles_budgeted_by_control_width() {
    let mut dut = make_wb();
    dut.cycle(|io| {
        for sn in 1..=4u64 {
            io.fu_complete.call(mk_bundle(sn, &[], 0));
        }
    });
    dut.tick(); // pass 1: Control width = 2
    dut.tick(); // sink commits pass 1; pass 2 processes remaining 2
    assert_eq!(dut.rob_sink.borrow().count, 1);
    assert_eq!(dut.rob_sink.borrow().sizes[0], 2);
    dut.tick(); // sink commits pass 2
    assert_eq!(dut.rob_sink.borrow().count, 2);
    assert_eq!(dut.rob_sink.borrow().sizes[1], 2);
}

#[test]
fn test_tp4_jal_report_precedes_completion() {
    let mut dut = Harness::<MAX_WIDTH>::with_cfg(
        [1, 2, 2, 2, 2, 2, 2, 2],
        [1, 2, 2, 2, 2, 2, 2, 2],
        None,
    );
    let mut jal = mk_bundle(2, &[11], 100);
    jal.is_branch = true;
    jal.branch_mispredict = true;
    jal.branch_taken = true;
    jal.actual_target = 0x4000;
    jal.rob_idx = 5;
    dut.cycle(|io| {
        io.fu_complete.call(mk_bundle(1, &[10], 100));
        io.fu_complete.call(jal);
    });
    dut.tick(); // pass 1: Phase 1 emits BOTH JAL reports; Phase 2 only writes bundle 1
    dut.tick(); // sinks commit pass 1; pass 2 writes JAL link reg
    assert_eq!(dut.ctrl_sink.borrow().resolve_count, 1);
    assert_eq!(dut.ctrl_sink.borrow().mispredict_count, 1);
    assert_eq!(dut.ctrl_sink.borrow().mispredicts[0].seqnum.probe_value(), 2);
    assert_eq!(dut.all_rf_writes(), vec![(10, 100)]);
    dut.tick(); // sinks commit pass 2
    assert!(dut.all_rf_writes().contains(&(11, 100)));
}

#[test]
fn test_tp7_squashed_bundles_process_free() {
    let mut dut = Harness::<MAX_WIDTH>::with_cfg(
        [1, 2, 2, 2, 2, 2, 2, 2],
        [1, 2, 2, 2, 2, 2, 2, 2],
        None,
    );
    dut.cycle(|io| {
        io.fu_complete.call(mk_bundle(1, &[10], 100));
        for sn in 2..=4u64 {
            let mut b = mk_bundle(sn, &[10 + sn as usize], 100);
            b.squashed = true;
            io.fu_complete.call(b);
        }
    });
    dut.tick(); // pass 1 processes live bundle + all 3 squashed free
    dut.tick(); // slots cleared
    assert_eq!(dut.all_rf_writes(), vec![(10, 100)]);
    assert_eq!(dut.dut.borrow().buf_used, 0);
    // All 8 slots are free again.
    dut.cycle(|io| {
        for sn in 10..18u64 {
            io.fu_complete.call(mk_bundle(sn, &[20], 100));
        }
    });
    dut.tick();
    assert_eq!(dut.dut.borrow().insert_drop_count.get(), 0);
}

// ---- Ratchet checklist extras ----

#[test]
fn test_reset_and_rerun() {
    let mut dut = make_wb();
    dut.cycle(|io| io.fu_complete.call(mk_bundle(1, &[5], 100)));
    dut.tick();
    assert!(dut.dut.borrow().completion_buf[0].valid);
    dut.tick_reset();
    assert!(!dut.dut.borrow().completion_buf[0].valid);
    assert_eq!(dut.dut.borrow().buf_used, 0);
}

#[test]
fn test_schedule_seed_invariance() {
    fn run(seed: Option<u64>) -> Vec<(usize, u64)> {
        let mut dut = Harness::<MAX_WIDTH>::new(seed);
        dut.cycle(|io| {
            io.fu_complete.call(mk_bundle(1, &[5, 257], 100));
            io.fu_complete.call(mk_bundle(2, &[6], 200));
        });
        dut.tick();
        dut.tick();
        dut.all_rf_writes()
    }
    assert_eq!(run(None), run(Some(42)));
    assert_eq!(run(None), run(Some(7)));
}

#[test]
fn test_fst_trace_smoke() {
    let mut dut = make_wb();
    let path = std::env::temp_dir().join("nova_write_back_trace.fst");
    dut.sim.trace_fst(&path).expect("trace starts");
    dut.cycle(|io| io.fu_complete.call(mk_bundle(1, &[5], 100)));
    dut.tick();
    dut.tick();
    dut.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
}
