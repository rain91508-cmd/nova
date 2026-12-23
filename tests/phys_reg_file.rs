//! Block-level tests for PhysRegFile, converted from
//! `o3-block-tests/PhysRegFile/test_phys_reg_file_cl.py`.

use nova::cl::params::{
    ALL_ONES_BYTE_ENABLE, DCACHE_READ_PORTS, FLAT_INDEX_BASE_CC, FLAT_INDEX_BASE_FLOAT,
    FLAT_INDEX_BASE_INT, FLAT_INDEX_BASE_MAT, FLAT_INDEX_BASE_VEC, FLAT_INDEX_BASE_VEC_ELEM,
    FLAT_INDEX_BASE_VEC_PRED, ISSUE_WIDTH_VECTOR, MAX_DATA_WIDTH, NUM_FUS_FLOAT, NUM_FUS_INT,
    NUM_FUS_VECTOR, NUM_PHYS_CC_REGS, NUM_PHYS_FLOAT_REGS, NUM_PHYS_INT_REGS, NUM_PHYS_MAT_REGS,
    NUM_PHYS_VEC_ELEM_REGS, NUM_PHYS_VEC_PRED_REGS, NUM_PHYS_VEC_REGS, VLOAD_PORTS,
    WRITEBACK_WIDTH_CC, WRITEBACK_WIDTH_FFLAGS, WRITEBACK_WIDTH_FLOAT, WRITEBACK_WIDTH_INT,
    WRITEBACK_WIDTH_MAT, WRITEBACK_WIDTH_VEC, WRITEBACK_WIDTH_VEC_ELEM, WRITEBACK_WIDTH_VEC_PRED,
    WRITE_PORTS_CC, WRITE_PORTS_FFLAGS, WRITE_PORTS_FLOAT, WRITE_PORTS_INT, WRITE_PORTS_MAT,
    WRITE_PORTS_VEC, WRITE_PORTS_VEC_ELEM, WRITE_PORTS_VEC_PRED,
};
use nova::cl::phys_reg_file::PhysRegFile;
use nova::cl::types::{
    PhysRegFileReadReq, PhysRegFileReadResp, PhysRegFileWritePort, PhysRegId, REG_CLASS_CC,
    REG_CLASS_FFLAGS, REG_CLASS_FLOAT, REG_CLASS_INT, REG_CLASS_MAT, REG_CLASS_MISC,
    REG_CLASS_VEC, REG_CLASS_VEC_ELEM, REG_CLASS_VEC_PRED,
};
use ratchet::{bind, Caller, CompHandle, Sim};

#[derive(Clone)]
struct Io {
    read_reg: Caller<PhysRegId, u128>,
    write_int: Vec<Caller<(usize, u64), ()>>,
    write_float: Vec<Caller<(usize, u64), ()>>,
    write_vec: Vec<Caller<(usize, u128), ()>>,
    write_vecelem: Vec<Caller<(usize, u64), ()>>,
    write_vecpred: Vec<Caller<(usize, u64), ()>>,
    write_mat: Vec<Caller<(usize, u128), ()>>,
    write_cc: Vec<Caller<(usize, u64), ()>>,
}

struct Harness<const NUM_CC: usize = NUM_PHYS_CC_REGS> {
    sim: Sim,
    _handle: CompHandle<
        PhysRegFile<
            NUM_PHYS_INT_REGS,
            NUM_PHYS_FLOAT_REGS,
            NUM_PHYS_VEC_REGS,
            NUM_PHYS_VEC_ELEM_REGS,
            NUM_PHYS_VEC_PRED_REGS,
            NUM_PHYS_MAT_REGS,
            NUM_CC,
            WRITE_PORTS_INT,
            WRITE_PORTS_FLOAT,
            WRITE_PORTS_VEC,
            WRITE_PORTS_VEC_ELEM,
            WRITE_PORTS_VEC_PRED,
            WRITE_PORTS_MAT,
            WRITE_PORTS_CC,
        >,
    >,
    io: Io,
}

impl<const NUM_CC: usize> Harness<NUM_CC> {
    fn new(seed: Option<u64>) -> Self {
        type Prf<const CC: usize> = PhysRegFile<
            NUM_PHYS_INT_REGS,
            NUM_PHYS_FLOAT_REGS,
            NUM_PHYS_VEC_REGS,
            NUM_PHYS_VEC_ELEM_REGS,
            NUM_PHYS_VEC_PRED_REGS,
            NUM_PHYS_MAT_REGS,
            CC,
            WRITE_PORTS_INT,
            WRITE_PORTS_FLOAT,
            WRITE_PORTS_VEC,
            WRITE_PORTS_VEC_ELEM,
            WRITE_PORTS_VEC_PRED,
            WRITE_PORTS_MAT,
            WRITE_PORTS_CC,
        >;
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let handle = sim.add_named("prf", Prf::<NUM_CC>::construct());

        let mut read_reg = Caller::unbound();
        bind(&mut read_reg, &handle, Prf::<NUM_CC>::read_reg_ref(0));
        sim.declare_external(&read_reg);

        let mut write_int = Vec::with_capacity(WRITE_PORTS_INT);
        for w in 0..WRITE_PORTS_INT {
            let mut c = Caller::unbound();
            bind(&mut c, &handle, Prf::<NUM_CC>::write_reg_int_ref(w));
            sim.declare_external(&c);
            write_int.push(c);
        }
        let mut write_float = Vec::with_capacity(WRITE_PORTS_FLOAT);
        for w in 0..WRITE_PORTS_FLOAT {
            let mut c = Caller::unbound();
            bind(&mut c, &handle, Prf::<NUM_CC>::write_reg_float_ref(w));
            sim.declare_external(&c);
            write_float.push(c);
        }
        let mut write_vec = Vec::with_capacity(WRITE_PORTS_VEC);
        for w in 0..WRITE_PORTS_VEC {
            let mut c = Caller::unbound();
            bind(&mut c, &handle, Prf::<NUM_CC>::write_reg_vec_ref(w));
            sim.declare_external(&c);
            write_vec.push(c);
        }
        let mut write_vecelem = Vec::with_capacity(WRITE_PORTS_VEC_ELEM);
        for w in 0..WRITE_PORTS_VEC_ELEM {
            let mut c = Caller::unbound();
            bind(&mut c, &handle, Prf::<NUM_CC>::write_reg_vecelem_ref(w));
            sim.declare_external(&c);
            write_vecelem.push(c);
        }
        let mut write_vecpred = Vec::with_capacity(WRITE_PORTS_VEC_PRED);
        for w in 0..WRITE_PORTS_VEC_PRED {
            let mut c = Caller::unbound();
            bind(&mut c, &handle, Prf::<NUM_CC>::write_reg_vecpred_ref(w));
            sim.declare_external(&c);
            write_vecpred.push(c);
        }
        let mut write_mat = Vec::with_capacity(WRITE_PORTS_MAT);
        for w in 0..WRITE_PORTS_MAT {
            let mut c = Caller::unbound();
            bind(&mut c, &handle, Prf::<NUM_CC>::write_reg_mat_ref(w));
            sim.declare_external(&c);
            write_mat.push(c);
        }
        let mut write_cc = Vec::with_capacity(WRITE_PORTS_CC);
        for w in 0..WRITE_PORTS_CC {
            let mut c = Caller::unbound();
            bind(&mut c, &handle, Prf::<NUM_CC>::write_reg_cc_ref(w));
            sim.declare_external(&c);
            write_cc.push(c);
        }

        sim.elaborate().expect("elaborate PhysRegFile");
        Harness {
            sim,
            _handle: handle,
            io: Io {
                read_reg,
                write_int,
                write_float,
                write_vec,
                write_vecelem,
                write_vecpred,
                write_mat,
                write_cc,
            },
        }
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
}

fn prid(reg_class: usize, index: usize) -> PhysRegId {
    PhysRegId {
        reg_class,
        index,
        flat_index: index,
    }
}

// ---- Group 1: PhysRegId & RegClass constants ----

#[test]
fn test_physreg_id_class_index_roundtrip() {
    let pr = PhysRegId {
        reg_class: REG_CLASS_INT,
        index: 5,
        flat_index: 5,
    };
    assert_eq!(pr.reg_class, REG_CLASS_INT);
    assert_eq!(pr.index, 5);
    assert_eq!(pr.flat_index, 5);
    let pr2 = pr;
    assert_eq!(pr2, pr);
}

#[test]
fn test_reg_class_enum_encoding() {
    assert_eq!(REG_CLASS_INT, 0);
    assert_eq!(REG_CLASS_FLOAT, 1);
    assert_eq!(REG_CLASS_VEC, 2);
    assert_eq!(REG_CLASS_VEC_ELEM, 3);
    assert_eq!(REG_CLASS_VEC_PRED, 4);
    assert_eq!(REG_CLASS_MAT, 5);
    assert_eq!(REG_CLASS_CC, 6);
    assert_eq!(REG_CLASS_FFLAGS, 7);
    assert_eq!(REG_CLASS_MISC, 8);
}

// ---- Group 2: Interface dataclasses ----

#[test]
fn test_write_port_dataclass_default() {
    let wp = PhysRegFileWritePort::default();
    assert!(!wp.valid);
    assert_eq!(wp.value, 0);
    assert_eq!(wp.byte_enable, (1u64 << (MAX_DATA_WIDTH / 8)) - 1);
    assert_eq!(wp.byte_enable, ALL_ONES_BYTE_ENABLE);
}

#[test]
fn test_write_port_dataclass_set_fields() {
    let wp = PhysRegFileWritePort {
        valid: true,
        phys_reg: PhysRegId {
            reg_class: REG_CLASS_INT,
            index: 10,
            flat_index: 10,
        },
        value: 0xDEAD,
        byte_enable: 0xFF,
    };
    assert!(wp.valid);
    assert_eq!(wp.phys_reg.index, 10);
    assert_eq!(wp.value, 0xDEAD);
    assert_eq!(wp.byte_enable, 0xFF);
}

#[test]
fn test_read_req_dataclass() {
    let rr = PhysRegFileReadReq {
        phys_reg: prid(REG_CLASS_INT, 3),
    };
    assert_eq!(rr.phys_reg.index, 3);
    assert_eq!(rr.phys_reg.reg_class, REG_CLASS_INT);
}

#[test]
fn test_read_resp_dataclass() {
    let rr = PhysRegFileReadResp {
        value: 0xCAFE,
        ready: true,
    };
    assert_eq!(rr.value, 0xCAFE);
    assert!(rr.ready);
}

#[test]
fn test_read_resp_default_ready_asserted() {
    let rr = PhysRegFileReadResp::default();
    assert!(rr.ready);
}

// ---- Group 3: Combinational readReg ----

#[test]
fn test_read_returns_zero_after_reset() {
    let mut dut = Harness::<0>::new(None);
    dut.cycle(|io| {
        assert_eq!(io.read_reg.call(prid(REG_CLASS_INT, 0)), 0);
    });
}

#[test]
fn test_read_reg_rdy_permanently_asserted() {
    let mut dut = Harness::<0>::new(None);
    dut.cycle(|io| {
        assert!(io.read_reg.rdy());
    });
}

#[test]
fn test_read_each_class_returns_zero_after_reset() {
    let mut dut = Harness::<0>::new(None);
    dut.cycle(|io| {
        assert_eq!(io.read_reg.call(prid(REG_CLASS_INT, 0)), 0);
        assert_eq!(io.read_reg.call(prid(REG_CLASS_FLOAT, 0)), 0);
        assert_eq!(io.read_reg.call(prid(REG_CLASS_VEC, 0)), 0);
        assert_eq!(io.read_reg.call(prid(REG_CLASS_VEC_ELEM, 0)), 0);
        assert_eq!(io.read_reg.call(prid(REG_CLASS_VEC_PRED, 0)), 0);
        assert_eq!(io.read_reg.call(prid(REG_CLASS_MAT, 0)), 0);
    });
}

// ---- Group 4: writeReg + commit + no-bypass ----

#[test]
fn test_write_visible_next_cycle_not_same_cycle() {
    let mut dut = Harness::<0>::new(None);
    dut.cycle(|io| {
        assert_eq!(io.read_reg.call(prid(REG_CLASS_INT, 10)), 0);
        io.write_int[0].call((FLAT_INDEX_BASE_INT + 10, 0xDEAD));
        assert_eq!(io.read_reg.call(prid(REG_CLASS_INT, 10)), 0);
    });
    dut.cycle(|io| {
        assert_eq!(io.read_reg.call(prid(REG_CLASS_INT, 10)), 0xDEAD);
    });
}

#[test]
fn test_multi_port_write_same_cycle() {
    let mut dut = Harness::<0>::new(None);
    dut.cycle(|io| {
        io.write_int[0].call((FLAT_INDEX_BASE_INT + 1, 0x11));
        io.write_int[1].call((FLAT_INDEX_BASE_INT + 2, 0x22));
    });
    dut.cycle(|io| {
        assert_eq!(io.read_reg.call(prid(REG_CLASS_INT, 1)), 0x11);
        assert_eq!(io.read_reg.call(prid(REG_CLASS_INT, 2)), 0x22);
    });
}

#[test]
fn test_per_class_isolation() {
    let mut dut = Harness::<0>::new(None);
    dut.cycle(|io| {
        io.write_int[0].call((FLAT_INDEX_BASE_INT + 3, 0xCAFE));
        io.write_float[0].call((FLAT_INDEX_BASE_FLOAT + 3, 0xBEEF));
        io.write_vec[0].call((FLAT_INDEX_BASE_VEC + 3, 0xFEED));
    });
    dut.cycle(|io| {
        assert_eq!(io.read_reg.call(prid(REG_CLASS_INT, 3)), 0xCAFE);
        assert_eq!(io.read_reg.call(prid(REG_CLASS_FLOAT, 3)), 0xBEEF);
        assert_eq!(io.read_reg.call(prid(REG_CLASS_VEC, 3)), 0xFEED);
    });
}

#[test]
fn test_write_to_each_class() {
    let mut dut = Harness::<0>::new(None);
    dut.cycle(|io| {
        io.write_int[0].call((FLAT_INDEX_BASE_INT + 1, 0xA1));
        io.write_float[0].call((FLAT_INDEX_BASE_FLOAT + 1, 0xA2));
        io.write_vec[0].call((FLAT_INDEX_BASE_VEC + 1, 0xA3));
        io.write_vecelem[0].call((FLAT_INDEX_BASE_VEC_ELEM + 1, 0xA4));
        io.write_vecpred[0].call((FLAT_INDEX_BASE_VEC_PRED + 1, 0xA5));
        io.write_mat[0].call((FLAT_INDEX_BASE_MAT + 1, 0xA6));
    });
    dut.cycle(|io| {
        assert_eq!(io.read_reg.call(prid(REG_CLASS_INT, 1)), 0xA1);
        assert_eq!(io.read_reg.call(prid(REG_CLASS_FLOAT, 1)), 0xA2);
        assert_eq!(io.read_reg.call(prid(REG_CLASS_VEC, 1)), 0xA3);
        assert_eq!(io.read_reg.call(prid(REG_CLASS_VEC_ELEM, 1)), 0xA4);
        assert_eq!(io.read_reg.call(prid(REG_CLASS_VEC_PRED, 1)), 0xA5);
        assert_eq!(io.read_reg.call(prid(REG_CLASS_MAT, 1)), 0xA6);
    });
}

#[test]
fn test_overwrite_via_two_writes() {
    let mut dut = Harness::<0>::new(None);
    dut.cycle(|io| {
        io.write_int[0].call((FLAT_INDEX_BASE_INT + 5, 0x111));
    });
    dut.cycle(|io| {
        assert_eq!(io.read_reg.call(prid(REG_CLASS_INT, 5)), 0x111);
        io.write_int[0].call((FLAT_INDEX_BASE_INT + 5, 0x222));
    });
    dut.cycle(|io| {
        assert_eq!(io.read_reg.call(prid(REG_CLASS_INT, 5)), 0x222);
    });
}

// ---- Group 5: N-2 duplicate-index invariant ----

#[test]
#[should_panic(expected = "duplicate write to int[5]")]
fn test_duplicate_index_same_class_raises() {
    let mut dut = Harness::<0>::new(None);
    dut.cycle(|io| {
        io.write_int[0].call((FLAT_INDEX_BASE_INT + 5, 0xAA));
        io.write_int[1].call((FLAT_INDEX_BASE_INT + 5, 0xBB));
    });
    dut.tick();
}

#[test]
fn test_duplicate_index_different_classes_ok() {
    let mut dut = Harness::<0>::new(None);
    dut.cycle(|io| {
        io.write_int[0].call((FLAT_INDEX_BASE_INT + 7, 0xAA));
        io.write_float[0].call((FLAT_INDEX_BASE_FLOAT + 7, 0xBB));
    });
    dut.cycle(|io| {
        assert_eq!(io.read_reg.call(prid(REG_CLASS_INT, 7)), 0xAA);
        assert_eq!(io.read_reg.call(prid(REG_CLASS_FLOAT, 7)), 0xBB);
    });
}

// ---- Group 6: CC class omission ----

#[test]
fn test_cc_class_omitted_when_zero() {
    let mut dut = Harness::<0>::new(None);
    dut.cycle(|io| {
        assert!(!io.write_cc[0].rdy(), "CC write port disabled when NUM_CC==0");
    });
}

#[test]
fn test_cc_read_returns_zero_when_omitted() {
    let mut dut = Harness::<0>::new(None);
    dut.cycle(|io| {
        assert_eq!(io.read_reg.call(prid(REG_CLASS_CC, 0)), 0);
    });
}

#[test]
fn test_cc_class_present_when_nonzero() {
    let mut dut = Harness::<64>::new(None);
    dut.cycle(|io| {
        assert!(io.write_cc[0].rdy());
        io.write_cc[0].call((FLAT_INDEX_BASE_CC + 4, 0xCC));
    });
    dut.cycle(|io| {
        assert_eq!(io.read_reg.call(prid(REG_CLASS_CC, 4)), 0xCC);
    });
}

// ---- Group 7: Reset clears pending ----

#[test]
fn test_reset_clears_pending() {
    let mut dut = Harness::<0>::new(None);
    dut.cycle(|io| {
        io.write_int[0].call((FLAT_INDEX_BASE_INT + 10, 0xDEAD));
    });
    dut.tick_reset();
    dut.cycle(|io| {
        assert_eq!(io.read_reg.call(prid(REG_CLASS_INT, 10)), 0);
    });
}

#[test]
fn test_reset_clears_pending_each_class() {
    let mut dut = Harness::<0>::new(None);
    dut.cycle(|io| {
        io.write_int[0].call((FLAT_INDEX_BASE_INT + 1, 0x1));
        io.write_float[0].call((FLAT_INDEX_BASE_FLOAT + 1, 0x2));
        io.write_vec[0].call((FLAT_INDEX_BASE_VEC + 1, 0x3));
    });
    dut.tick_reset();
    dut.cycle(|io| {
        assert_eq!(io.read_reg.call(prid(REG_CLASS_INT, 1)), 0);
        assert_eq!(io.read_reg.call(prid(REG_CLASS_FLOAT, 1)), 0);
        assert_eq!(io.read_reg.call(prid(REG_CLASS_VEC, 1)), 0);
    });
}

// ---- Group 8: Write port params ----

#[test]
fn test_params_per_class_writeports() {
    assert_eq!(WRITEBACK_WIDTH_INT, NUM_FUS_INT + DCACHE_READ_PORTS + 1);
    assert_eq!(WRITEBACK_WIDTH_FLOAT, NUM_FUS_FLOAT + DCACHE_READ_PORTS);
    assert_eq!(WRITEBACK_WIDTH_VEC, NUM_FUS_VECTOR + VLOAD_PORTS);
    assert_eq!(WRITEBACK_WIDTH_FFLAGS, NUM_FUS_FLOAT);
    assert_eq!(WRITEBACK_WIDTH_VEC_ELEM, ISSUE_WIDTH_VECTOR);
    assert_eq!(WRITEBACK_WIDTH_VEC_PRED, ISSUE_WIDTH_VECTOR);
    assert_eq!(WRITEBACK_WIDTH_MAT, ISSUE_WIDTH_VECTOR);
    assert_eq!(WRITE_PORTS_INT, WRITEBACK_WIDTH_INT);
    assert_eq!(WRITE_PORTS_FLOAT, WRITEBACK_WIDTH_FLOAT);
    assert_eq!(WRITE_PORTS_VEC, WRITEBACK_WIDTH_VEC);
    assert_eq!(WRITE_PORTS_VEC_ELEM, WRITEBACK_WIDTH_VEC_ELEM);
    assert_eq!(WRITE_PORTS_VEC_PRED, WRITEBACK_WIDTH_VEC_PRED);
    assert_eq!(WRITE_PORTS_MAT, WRITEBACK_WIDTH_MAT);
    assert_eq!(WRITE_PORTS_CC, WRITEBACK_WIDTH_CC);
    assert_eq!(WRITE_PORTS_FFLAGS, WRITEBACK_WIDTH_FFLAGS);
}

#[test]
fn test_write_ports_match_constructed_methods() {
    let dut = Harness::<0>::new(None);
    assert_eq!(dut.io.write_int.len(), WRITE_PORTS_INT);
    assert_eq!(dut.io.write_float.len(), WRITE_PORTS_FLOAT);
    assert_eq!(dut.io.write_vec.len(), WRITE_PORTS_VEC);
    assert_eq!(dut.io.write_vecelem.len(), WRITE_PORTS_VEC_ELEM);
    assert_eq!(dut.io.write_vecpred.len(), WRITE_PORTS_VEC_PRED);
    assert_eq!(dut.io.write_mat.len(), WRITE_PORTS_MAT);
}

// ---- Group 9: Timing ----

#[test]
fn test_read_latency_zero_cycles() {
    let mut dut = Harness::<0>::new(None);
    dut.cycle(|io| {
        assert_eq!(io.read_reg.call(prid(REG_CLASS_INT, 0)), 0);
    });
}

#[test]
fn test_write_latency_one_cycle() {
    let mut dut = Harness::<0>::new(None);
    dut.cycle(|io| {
        io.write_int[0].call((FLAT_INDEX_BASE_INT + 2, 0xBEEF));
        assert_eq!(io.read_reg.call(prid(REG_CLASS_INT, 2)), 0);
    });
    dut.cycle(|io| {
        assert_eq!(io.read_reg.call(prid(REG_CLASS_INT, 2)), 0xBEEF);
    });
}

#[test]
fn test_chained_writes_each_cycle() {
    let mut dut = Harness::<0>::new(None);
    for i in 0..4usize {
        dut.cycle(|io| {
            io.write_int[0].call((FLAT_INDEX_BASE_INT + i, 0x10 + i as u64));
        });
        dut.cycle(|io| {
            assert_eq!(
                io.read_reg.call(prid(REG_CLASS_INT, i)),
                (0x10 + i as u64) as u128
            );
        });
    }
}

// ---- Ratchet checklist extras ----

#[test]
fn test_schedule_seed_invariance() {
    fn run(seed: Option<u64>) -> Vec<u128> {
        let mut dut = Harness::<0>::new(seed);
        let mut out = Vec::new();
        dut.cycle(|io| {
            io.write_int[0].call((FLAT_INDEX_BASE_INT + 1, 0x1111));
            io.write_float[0].call((FLAT_INDEX_BASE_FLOAT + 2, 0x2222));
            io.write_vec[0].call((FLAT_INDEX_BASE_VEC + 3, 0x3333_4444_5555_6666_7777));
        });
        dut.cycle(|io| {
            out.push(io.read_reg.call(prid(REG_CLASS_INT, 1)));
            out.push(io.read_reg.call(prid(REG_CLASS_FLOAT, 2)));
            out.push(io.read_reg.call(prid(REG_CLASS_VEC, 3)));
        });
        out
    }
    assert_eq!(run(None), run(Some(42)));
    assert_eq!(run(None), run(Some(7)));
}

#[test]
fn test_fst_trace_smoke() {
    let mut dut = Harness::<0>::new(None);
    let path = std::env::temp_dir().join("nova_phys_reg_file_trace.fst");
    dut.sim.trace_fst(&path).expect("trace starts");
    dut.cycle(|io| {
        io.write_int[0].call((FLAT_INDEX_BASE_INT + 1, 0x1234));
    });
    dut.cycle(|io| {
        assert_eq!(io.read_reg.call(prid(REG_CLASS_INT, 1)), 0x1234);
    });
    dut.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
}
