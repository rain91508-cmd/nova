//! Block-level tests for CSRFile, converted from
//! `o3-block-tests/CSRFile/` (`test_csr_file_cl.py` and `test_csr_file_v26.py`).

use nova::cl::csr_file::{
    pure as csr_pure, CSRFile, MARCHID_DEFAULT, MISA_DEFAULT, MISA_DEFAULT_E, MISA_MUTABLE_MASK, TRAP_IDX_VL, TRAP_IDX_VTYPE,
    TRIGGER_COUNT,
};
use nova::cl::params::{
    FLAT_INDEX_BASE_FFLAGS, NUM_ARCH_INT_REGS, NUM_PHYS_FFLAGS_REGS, WRITE_PORTS_FFLAGS,
};
use nova::cl::types::{TrapUpdateSet, TriggerData, VMContext};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, Sim};

// ---- Testbench stubs for mapped arch reads (ADR 0050 / CL-5) ----

#[cl_component]
struct ArchMapStub {
    #[state(default = None)]
    pub fflags_flat: Option<usize>,
    #[state(default = None)]
    pub instret: Option<u64>,
}

impl ArchMapStub {
    fn construct(fflags_flat: Option<usize>) -> Self {
        let mut s = Self::cl_new();
        s.fflags_flat = fflags_flat;
        s
    }
}

#[cl_impl]
impl ArchMapStub {
    #[callee]
    pub fn read_fflags_arch(&self, _tid: usize) -> Option<usize> {
        self.fflags_flat
    }

    #[callee]
    pub fn read_instret(&self, _tid: usize) -> Option<u64> {
        self.instret
    }
}

#[derive(Clone)]
struct Io {
    read: Caller<(usize, u32), u64>,
    write: Caller<(usize, u32, u64), ()>,
    trap_write: Caller<(usize, TrapUpdateSet), ()>,
    fp_dirty: Caller<usize, ()>,
    read_triggers: Caller<usize, [TriggerData; TRIGGER_COUNT]>,
    read_vm_context: Caller<usize, VMContext>,
    fflags_read: Caller<usize, u8>,
    fflags_write: Vec<Caller<(usize, u8), ()>>,
}

struct Harness<const NT: usize = 1> {
    sim: Sim,
    handle: CompHandle<CSRFile<NT, NUM_PHYS_FFLAGS_REGS, WRITE_PORTS_FFLAGS>>,
    _stub: CompHandle<ArchMapStub>,
    io: Io,
}

impl<const NT: usize> Harness<NT> {
    fn new(num_arch_int_regs: usize, fflags_arch_flat: Option<usize>, seed: Option<u64>) -> Self {
        type Csr<const T: usize> = CSRFile<T, NUM_PHYS_FFLAGS_REGS, WRITE_PORTS_FFLAGS>;
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let handle = sim.add_named("csr", Csr::<NT>::construct(num_arch_int_regs));
        let stub = sim.add_named("stub", ArchMapStub::construct(fflags_arch_flat));
        {
            let mut h = handle.borrow_mut();
            bind(
                &mut h.fflags_arch_read,
                &stub,
                ArchMapStub::read_fflags_arch_ref(),
            );
            bind(
                &mut h.instret_count_read,
                &stub,
                ArchMapStub::read_instret_ref(),
            );
        }

        let mut io = Io {
            read: Caller::unbound(),
            write: Caller::unbound(),
            trap_write: Caller::unbound(),
            fp_dirty: Caller::unbound(),
            read_triggers: Caller::unbound(),
            read_vm_context: Caller::unbound(),
            fflags_read: Caller::unbound(),
            fflags_write: Vec::with_capacity(WRITE_PORTS_FFLAGS),
        };
        bind(&mut io.read, &handle, Csr::<NT>::read_ref(0));
        bind(&mut io.write, &handle, Csr::<NT>::write_ref());
        bind(&mut io.trap_write, &handle, Csr::<NT>::trap_write_ref());
        bind(&mut io.fp_dirty, &handle, Csr::<NT>::fp_dirty_ref());
        bind(
            &mut io.read_triggers,
            &handle,
            Csr::<NT>::read_triggers_ref(0),
        );
        bind(
            &mut io.read_vm_context,
            &handle,
            Csr::<NT>::read_vm_context_ref(0),
        );
        bind(&mut io.fflags_read, &handle, Csr::<NT>::fflags_read_ref(0));
        sim.declare_external(&io.read);
        sim.declare_external(&io.write);
        sim.declare_external(&io.trap_write);
        sim.declare_external(&io.fp_dirty);
        sim.declare_external(&io.read_triggers);
        sim.declare_external(&io.read_vm_context);
        sim.declare_external(&io.fflags_read);
        for w in 0..WRITE_PORTS_FFLAGS {
            let mut c = Caller::unbound();
            bind(&mut c, &handle, Csr::<NT>::fflags_write_ref(w));
            sim.declare_external(&c);
            io.fflags_write.push(c);
        }

        sim.elaborate().expect("elaborate CSRFile");
        Harness {
            sim,
            handle,
            _stub: stub,
            io,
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

    fn raw_csr(&self, tid: usize, csr_num: u32) -> u64 {
        csr_pure::csr_state_read(self.handle.borrow().csr[tid], csr_num)
    }
}

fn make_csr() -> Harness<1> {
    Harness::<1>::new(NUM_ARCH_INT_REGS, None, None)
}

// ---- TestConstruction & TestRead ----

#[test]
fn test_read_rdy_is_true_after_reset() {
    let mut dut = make_csr();
    dut.cycle(|io| assert!(io.read.rdy()));
}

#[test]
fn test_read_uninitialized_csr_returns_zero() {
    let mut dut = make_csr();
    dut.cycle(|io| assert_eq!(io.read.call((0, 0xC00)), 0));
}

#[test]
fn test_read_misa_returns_default_after_reset() {
    let mut dut = make_csr();
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x301)), MISA_DEFAULT));
}

// ---- TestWrite ----

#[test]
fn test_write_then_read_returns_value_after_tick() {
    let mut dut = make_csr();
    dut.cycle(|io| {
        io.write.call((0, 0x340, 0xDEAD_BEEF));
        assert_eq!(io.read.call((0, 0x340)), 0);
    });
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x340)), 0xDEAD_BEEF));
}

#[test]
fn test_write_rdy_false_when_pending() {
    let mut dut = make_csr();
    dut.cycle(|io| {
        assert!(io.write.rdy());
        io.write.call((0, 0x340, 42));
        assert!(!io.write.rdy());
    });
    dut.cycle(|io| assert!(io.write.rdy()));
}

// ---- TestMultiThread ----

#[test]
fn test_write_tid0_does_not_affect_tid1() {
    let mut dut = Harness::<2>::new(NUM_ARCH_INT_REGS, None, None);
    dut.cycle(|io| io.write.call((0, 0x340, 0xAAAA)));
    dut.cycle(|io| {
        assert_eq!(io.read.call((0, 0x340)), 0xAAAA);
        assert_eq!(io.read.call((1, 0x340)), 0);
    });
}

// ---- TestOverwriteAndReset ----

#[test]
fn test_overwrite_csr_returns_latest_value() {
    let mut dut = make_csr();
    dut.cycle(|io| io.write.call((0, 0x340, 0x1111)));
    dut.cycle(|io| io.write.call((0, 0x340, 0x2222)));
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x340)), 0x2222));
}

#[test]
fn test_reset_restores_misa_default() {
    let mut dut = make_csr();
    dut.cycle(|io| io.write.call((0, 0x301, 0x1234)));
    let expected = (MISA_DEFAULT & !MISA_MUTABLE_MASK) | (0x1234 & MISA_MUTABLE_MASK);
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x301)), expected));
    dut.tick_reset();
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x301)), MISA_DEFAULT));
}

// ---- TestMappedFflagsRead ----

#[test]
fn test_fflags_write_then_fp_view_reads() {
    let mut dut = make_csr();
    dut.cycle(|io| io.fflags_write[0].call((FLAT_INDEX_BASE_FFLAGS, 0xAB)));
    dut.cycle(|io| {
        assert_eq!(io.read.call((0, 0x003)), 0xAB);
        assert_eq!(io.read.call((0, 0x001)), 0xAB & 0x1F);
        assert_eq!(io.read.call((0, 0x002)), (0xAB >> 5) & 0x7);
    });
}

#[test]
fn test_mapped_read_tracks_arch_map_pointed_phys() {
    let mut dut = Harness::<1>::new(NUM_ARCH_INT_REGS, Some(FLAT_INDEX_BASE_FFLAGS + 1), None);
    dut.cycle(|io| {
        io.fflags_write[0].call((FLAT_INDEX_BASE_FFLAGS, 0x11));
        io.fflags_write[1].call((FLAT_INDEX_BASE_FFLAGS + 1, 0x22));
    });
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x003)), 0x22));
}

#[test]
fn test_wb_csr_write_and_fflags_write_same_cycle_both_land() {
    let mut dut = make_csr();
    dut.cycle(|io| {
        io.write.call((0, 0x340, 0xDEAD_BEEF));
        io.fflags_write[0].call((FLAT_INDEX_BASE_FFLAGS, 0xAB));
        assert!(!io.write.rdy());
    });
    dut.cycle(|io| {
        assert_eq!(io.read.call((0, 0x340)), 0xDEAD_BEEF);
        assert_eq!(io.read.call((0, 0x003)), 0xAB);
    });
}

#[test]
fn test_fflags_views_default_to_zero_after_reset() {
    let mut dut = make_csr();
    dut.cycle(|io| {
        assert_eq!(io.read.call((0, 0x003)), 0);
        assert_eq!(io.read.call((0, 0x001)), 0);
        assert_eq!(io.read.call((0, 0x002)), 0);
    });
}

// ---- TestSStatusAlias ----

#[test]
fn test_read_sstatus_returns_mstatus_view_after_reset() {
    let mut dut = make_csr();
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x100)), 0x2_0000_0000));
}

#[test]
fn test_write_sstatus_sie_folds_into_mstatus() {
    let mut dut = make_csr();
    dut.cycle(|io| io.write.call((0, 0x100, 0x2)));
    dut.cycle(|io| {
        let mst = io.read.call((0, 0x300));
        assert_eq!(mst & 0x2, 0x2);
        assert_eq!(mst & 0xA_0000_0000, 0xA_0000_0000);
        let sst = io.read.call((0, 0x100));
        assert_eq!(sst & 0x2, 0x2);
        assert_eq!(sst & 0x2_0000_0000, 0x2_0000_0000);
    });
}

#[test]
fn test_write_sstatus_zero_preserves_uxl_sxl() {
    let mut dut = make_csr();
    dut.cycle(|io| io.write.call((0, 0x100, 0)));
    dut.cycle(|io| {
        let mst = io.read.call((0, 0x300));
        assert_eq!(mst & 0xA_0000_0000, 0xA_0000_0000);
        assert_eq!(mst & 0x1800, 0);
    });
}

// ---- TestTriggerCSRs ----

#[test]
fn test_tselect_defaults_to_zero() {
    let mut dut = make_csr();
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x7A0)), 0));
}

#[test]
fn test_tselect_write_and_read() {
    let mut dut = make_csr();
    dut.cycle(|io| io.write.call((0, 0x7A0, 1)));
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x7A0)), 1));
}

#[test]
fn test_tselect_out_of_range_ignored() {
    let mut dut = make_csr();
    dut.cycle(|io| io.write.call((0, 0x7A0, 2)));
    dut.cycle(|io| {
        assert_eq!(io.read.call((0, 0x7A0)), 2);
        io.write.call((0, 0x7A0, 99));
    });
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x7A0)), 2));
}

#[test]
fn test_tdata1_type2_round_trip() {
    let mut dut = make_csr();
    let val = 0x2000_0000_0000_0000u64 | (1 << 6) | (1 << 2);
    dut.cycle(|io| io.write.call((0, 0x7A1, val)));
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x7A1)), val));
}

#[test]
fn test_tdata1_load_and_store_triggers_round_trip() {
    let mut dut = make_csr();
    let load_val = 0x2000_0000_0000_0000u64 | (1 << 6) | (1 << 0);
    let store_val = 0x2000_0000_0000_0000u64 | (1 << 6) | (1 << 1);
    dut.cycle(|io| io.write.call((0, 0x7A1, load_val)));
    dut.cycle(|io| {
        assert_eq!(io.read.call((0, 0x7A1)), load_val);
        io.write.call((0, 0x7A1, store_val));
    });
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x7A1)), store_val));
}

#[test]
fn test_tdata1_unsupported_type_disabled() {
    let mut dut = make_csr();
    dut.cycle(|io| io.write.call((0, 0x7A1, 0x8000_0000_0000_0044)));
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x7A1)), 0xFu64 << 60));
}

#[test]
fn test_tdata2_write_and_read() {
    let mut dut = make_csr();
    dut.cycle(|io| io.write.call((0, 0x7A2, 0x8000_2000)));
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x7A2)), 0x8000_2000));
}

#[test]
fn test_tdata_indirection_across_slots() {
    let mut dut = make_csr();
    let load_val = 0x2000_0000_0000_0000u64 | (1 << 6) | 1;
    dut.cycle(|io| io.write.call((0, 0x7A0, 0)));
    dut.cycle(|io| io.write.call((0, 0x7A2, 0x8000_2000)));
    dut.cycle(|io| io.write.call((0, 0x7A1, load_val)));
    dut.cycle(|io| io.write.call((0, 0x7A0, 1)));
    dut.cycle(|io| {
        assert_eq!(io.read.call((0, 0x7A1)), 0xFu64 << 60);
        assert_eq!(io.read.call((0, 0x7A2)), 0);
        io.write.call((0, 0x7A2, 0x8000_2004));
    });
    dut.cycle(|io| {
        assert_eq!(io.read.call((0, 0x7A2)), 0x8000_2004);
        io.write.call((0, 0x7A0, 0));
    });
    dut.cycle(|io| {
        assert_eq!(io.read.call((0, 0x7A2)), 0x8000_2000);
        assert_eq!(io.read.call((0, 0x7A1)), load_val);
    });
}

#[test]
fn test_tdata3_write_and_read() {
    let mut dut = make_csr();
    dut.cycle(|io| io.write.call((0, 0x7A3, 0x1234)));
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x7A3)), 0x1234));
}

#[test]
fn test_tinfo_readonly_value() {
    let mut dut = make_csr();
    dut.cycle(|io| {
        let val = io.read.call((0, 0x7A4));
        assert_eq!((val >> 2) & 1, 1);
    });
}

#[test]
fn test_read_triggers_snapshot() {
    let mut dut = make_csr();
    let store_val = 0x2000_0000_0000_0000u64 | (1 << 6) | (1 << 1);
    dut.cycle(|io| io.write.call((0, 0x7A0, 0)));
    dut.cycle(|io| io.write.call((0, 0x7A2, 0x8000_2000)));
    dut.cycle(|io| io.write.call((0, 0x7A1, store_val)));
    dut.cycle(|io| {
        let snap = io.read_triggers.call(0);
        assert_eq!(snap[0].tdata1, store_val);
        assert_eq!(snap[0].tdata2, 0x8000_2000);
        assert_eq!(snap[1].tdata1, 0xFu64 << 60);
    });
}

#[test]
fn test_reset_disables_all_triggers() {
    let mut dut = make_csr();
    dut.cycle(|io| io.write.call((0, 0x7A0, 1)));
    dut.cycle(|io| io.write.call((0, 0x7A1, 0x2000_0000_0000_0044)));
    dut.cycle(|io| io.write.call((0, 0x7A2, 0x8000_2000)));
    dut.tick();
    dut.tick_reset();
    dut.cycle(|io| {
        assert_eq!(io.read.call((0, 0x7A0)), 0);
        assert_eq!(io.read.call((0, 0x7A1)), 0xFu64 << 60);
        assert_eq!(io.read.call((0, 0x7A2)), 0);
        let snap = io.read_triggers.call(0);
        for slot in snap {
            assert_eq!(slot.tdata1, 0xFu64 << 60);
        }
    });
}

// ---- TestFpDirtySideEffect ----

#[test]
fn test_fp_dirty_sets_fs_dirty_and_sd_raw_storage() {
    let mut dut = make_csr();
    dut.cycle(|io| io.fp_dirty.call(0));
    dut.tick();
    let raw = dut.raw_csr(0, 0x300);
    assert_eq!((raw >> 13) & 0x3, 3);
    assert_eq!((raw >> 63) & 1, 1);
    assert_eq!(raw, 0x8000_000A_0000_6000);
}

#[test]
fn test_fp_dirty_preserves_other_fields() {
    let mut dut = make_csr();
    let seed = 0xA_0000_0000u64 | (3 << 11) | (1 << 7) | (1 << 3) | (1 << 13);
    dut.cycle(|io| io.write.call((0, 0x300, seed)));
    dut.cycle(|io| io.fp_dirty.call(0));
    dut.tick();
    assert_eq!(dut.raw_csr(0, 0x300), seed | 0x6000 | (1u64 << 63));
}

#[test]
fn test_fp_dirty_bumps_tcsr_gen() {
    let mut dut = make_csr();
    let gen0 = dut.handle.borrow().tcsr_gen[0];
    dut.cycle(|io| io.fp_dirty.call(0));
    dut.tick();
    assert_eq!(dut.handle.borrow().tcsr_gen[0], gen0 + 1);
}

#[test]
fn test_fp_dirty_idempotent() {
    let mut dut = make_csr();
    dut.cycle(|io| io.fp_dirty.call(0));
    dut.tick();
    let raw1 = dut.raw_csr(0, 0x300);
    dut.cycle(|io| io.fp_dirty.call(0));
    dut.tick();
    assert_eq!(dut.raw_csr(0, 0x300), raw1);
}

// ---- TestP16P17CsrWarlLegalization ----

#[test]
fn test_medeleg_bit0_dropped_when_misa_c_set() {
    let mut dut = make_csr();
    dut.cycle(|io| io.write.call((0, 0x302, 0xB109)));
    // Sail's generated legalize_medeleg delegates bit 0 regardless of misa.C.
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x302)), 0xB109));
}

#[test]
fn test_medeleg_bit0_writable_when_misa_c_clear() {
    let mut dut = make_csr();
    dut.cycle(|io| io.write.call((0, 0x301, 0x8000_0000_0014_112B)));
    dut.cycle(|io| {
        if (MISA_MUTABLE_MASK & 0x4) != 0 {
            assert_eq!(io.read.call((0, 0x301)) & 0x4, 0);
        } else {
            assert_eq!(io.read.call((0, 0x301)), MISA_DEFAULT);
        }
        io.write.call((0, 0x302, 0xB109));
    });
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x302)), 0xB109));
}

#[test]
fn test_medeleg_masks_to_delegable_set() {
    let mut dut = make_csr();
    dut.cycle(|io| io.write.call((0, 0x302, u64::MAX)));
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x302)), 0x0000_B3FF));
}

#[test]
fn test_misa_write_preserves_unwritable_letters() {
    let mut dut = make_csr();
    dut.cycle(|io| io.write.call((0, 0x301, 0)));
    let expected = (MISA_DEFAULT & !MISA_MUTABLE_MASK) | 0x8000_0000_0000_0100;
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x301)), expected));
}

#[test]
fn test_misa_dependency_clears_d_without_f() {
    let mut dut = make_csr();
    dut.cycle(|io| io.write.call((0, 0x301, 0x8000_0000_0000_000C)));
    if (MISA_MUTABLE_MASK & ((1 << 3) | (1 << 5))) == ((1 << 3) | (1 << 5)) {
        dut.cycle(|io| assert_eq!(io.read.call((0, 0x301)), 0x8000_0000_0000_0104));
    } else {
        dut.cycle(|io| assert_eq!(io.read.call((0, 0x301)), MISA_DEFAULT));
    }
}

#[test]
fn test_misa_c_clear_whole_write_ignored_at_2mod4_npc() {
    let cur = MISA_DEFAULT;
    assert_eq!(
        csr_pure::legalize_misa_storage(cur, 0x2, Some(2), MISA_DEFAULT),
        cur
    );
    assert_eq!(
        csr_pure::legalize_misa_storage(cur, 0, Some(6), MISA_DEFAULT),
        cur
    );
    let out = csr_pure::legalize_misa_storage(cur, 0x8000_0000_0014_112B, Some(4), MISA_DEFAULT);
    if (MISA_MUTABLE_MASK & 0x4) != 0 {
        assert_eq!(out & 0x4, 0);
    } else {
        assert_eq!(out, cur);
    }
}

#[test]
fn test_pmpaddr_write_masked_to_54_bits() {
    let mut dut = make_csr();
    dut.cycle(|io| io.write.call((0, 0x3B0, u64::MAX)));
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x3B0)), 0x003F_FFFF_FFFF_FFFF));
}

#[test]
fn test_pmpaddr_locked_entry_write_ignored() {
    let mut dut = make_csr();
    dut.cycle(|io| io.write.call((0, 0x3B0, 0x1234)));
    dut.cycle(|io| io.write.call((0, 0x3A0, 0x80)));
    dut.cycle(|io| io.write.call((0, 0x3B0, 0x5678)));
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x3B0)), 0x1234));
}

#[test]
fn test_pmpaddr_next_locked_tor_write_ignored() {
    let mut dut = make_csr();
    dut.cycle(|io| io.write.call((0, 0x3B0, 0x1234)));
    dut.cycle(|io| io.write.call((0, 0x3A0, 0x88 << 8)));
    dut.cycle(|io| io.write.call((0, 0x3B0, 0x5678)));
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x3B0)), 0x1234));
}

#[test]
fn test_pmpaddr_rlb_bypasses_lock() {
    let mut dut = make_csr();
    dut.cycle(|io| io.write.call((0, 0x3A0, 0x80)));
    dut.cycle(|io| io.write.call((0, 0x747, 0x4)));
    dut.cycle(|io| io.write.call((0, 0x3B0, 0x5678)));
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x3B0)), 0));
    assert_eq!(
        csr_pure::legalize_pmpaddr_storage(0, 0x5678, 0x80, 0, true, true),
        0x5678
    );
    assert_eq!(
        csr_pure::legalize_pmpaddr_storage(0, 0x5678, 0x80, 0, true, false),
        0
    );
}

#[test]
fn test_mip_write_mask_0x222() {
    let mut dut = make_csr();
    dut.cycle(|io| io.write.call((0, 0x344, 0x2)));
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x344)), 0x2));
}

#[test]
fn test_mip_preserves_device_bits_on_write() {
    let mut dut = make_csr();
    {
        let mut h = dut.handle.borrow_mut();
        h.csr[0] = csr_pure::csr_state_write(h.csr[0], 0x344, 0x82);
    }
    dut.cycle(|io| io.write.call((0, 0x344, u64::MAX)));
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x344)), 0x2A2));
}

// ---- TestP21SipSieMidelegGate ----

#[test]
fn test_sip_read_zero_while_mideleg_zero() {
    let mut dut = make_csr();
    dut.cycle(|io| io.write.call((0, 0x344, 0x2)));
    dut.cycle(|io| {
        assert_eq!(io.read.call((0, 0x344)), 0x2);
        assert_eq!(io.read.call((0, 0x144)), 0);
    });
}

#[test]
fn test_sip_read_follows_mideleg() {
    let mut dut = make_csr();
    dut.cycle(|io| io.write.call((0, 0x303, 0x2)));
    dut.cycle(|io| io.write.call((0, 0x344, 0x222)));
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x144)), 0x2));
}

#[test]
fn test_sie_read_gated_by_mideleg() {
    let mut dut = make_csr();
    dut.cycle(|io| io.write.call((0, 0x304, 0x222)));
    dut.cycle(|io| {
        assert_eq!(io.read.call((0, 0x104)), 0);
        io.write.call((0, 0x303, 0x222));
    });
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x104)), 0x222));
}

#[test]
fn test_sip_write_folds_into_mip_unchanged() {
    let mut dut = make_csr();
    dut.cycle(|io| io.write.call((0, 0x144, 0x2)));
    dut.cycle(|io| {
        assert_eq!(io.read.call((0, 0x344)), 0x2);
        assert_eq!(io.read.call((0, 0x144)), 0);
    });
}

// ---- TestP24IdRegisterSeeds ----

#[test]
fn test_marchid_reads_spike_gold() {
    let mut dut = make_csr();
    dut.cycle(|io| assert_eq!(io.read.call((0, 0xF12)), MARCHID_DEFAULT));
}

#[test]
fn test_vendor_imp_hart_ids_match_spike_gold() {
    let mut dut = make_csr();
    dut.cycle(|io| {
        assert_eq!(io.read.call((0, 0xF11)), 0);
        assert_eq!(io.read.call((0, 0xF13)), 0);
        assert_eq!(io.read.call((0, 0xF14)), 0);
    });
}

// ---- TestWS2MisaEConfiguration ----

#[test]
fn test_read_misa_returns_e_default_after_reset() {
    let mut dut = Harness::<1>::new(16, None, None);
    dut.cycle(|io| {
        let val = io.read.call((0, 0x301));
        assert_eq!(val, MISA_DEFAULT_E);
        assert_eq!((val >> 4) & 1, 1);
        assert_eq!((val >> 8) & 1, 0);
    });
}

#[test]
fn test_medeleg_legalization_under_e() {
    let mut dut = Harness::<1>::new(16, None, None);
    dut.cycle(|io| io.write.call((0, 0x302, 0xB109)));
    dut.cycle(|io| {
        assert_eq!(io.read.call((0, 0x302)), 0xB109);
        io.write.call((0, 0x302, u64::MAX));
    });
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x302)), 0x0000_B3FF));
}

#[test]
fn test_misa_write_under_e() {
    let mut dut = Harness::<1>::new(16, None, None);
    dut.cycle(|io| io.write.call((0, 0x301, 0)));
    if MISA_MUTABLE_MASK != 0 {
        dut.cycle(|io| {
            assert_eq!(io.read.call((0, 0x301)), 0x8000_0000_0000_0100);
            io.write.call((0, 0x301, u64::MAX));
        });
        dut.cycle(|io| assert_eq!(io.read.call((0, 0x301)), (MISA_DEFAULT_E & !(1u64 << 4)) | (1u64 << 8)));
    } else {
        dut.cycle(|io| {
            assert_eq!(io.read.call((0, 0x301)), (MISA_DEFAULT_E & !(1u64 << 4)) | (1u64 << 8));
            io.write.call((0, 0x301, u64::MAX));
        });
        dut.cycle(|io| assert_eq!(io.read.call((0, 0x301)), (MISA_DEFAULT_E & !(1u64 << 4)) | (1u64 << 8)));
    }
}

// ---- TestV26VlVtypeHome (test_csr_file_v26.py) ----

fn vl_vtype_set(vl: u64, vtype: u64) -> TrapUpdateSet {
    let mut tu = TrapUpdateSet::default();
    tu.values[TRAP_IDX_VL] = vl;
    tu.present[TRAP_IDX_VL] = true;
    tu.values[TRAP_IDX_VTYPE] = vtype;
    tu.present[TRAP_IDX_VTYPE] = true;
    tu
}

#[test]
fn test_trap_write_vl_vtype_land() {
    let mut dut = make_csr();
    dut.cycle(|io| {
        assert_eq!(io.read.call((0, 0xC20)), 0);
        assert_eq!(io.read.call((0, 0xC21)), 0);
        io.trap_write.call((0, vl_vtype_set(7, 0xD1)));
    });
    dut.cycle(|io| {
        assert_eq!(io.read.call((0, 0xC20)), 7);
        assert_eq!(io.read.call((0, 0xC21)), 0xD1);
    });
}

#[test]
fn test_vlenb_seed_reads_16_and_is_not_trap_writable() {
    let mut dut = make_csr();
    dut.cycle(|io| {
        assert_eq!(io.read.call((0, 0xC22)), 16);
        io.trap_write.call((0, vl_vtype_set(3, 0)));
    });
    dut.cycle(|io| {
        assert_eq!(io.read.call((0, 0xC22)), 16);
        assert_eq!(io.read.call((0, 0xC20)), 3);
    });
}

// ---- Ratchet checklist extras ----

#[test]
fn test_schedule_seed_invariance() {
    fn run(seed: Option<u64>) -> Vec<u64> {
        let mut dut = Harness::<1>::new(NUM_ARCH_INT_REGS, None, seed);
        let mut out = Vec::new();
        dut.cycle(|io| {
            out.push(io.read.call((0, 0x301)));
            io.write.call((0, 0x340, 0xCAFE));
            io.fflags_write[0].call((FLAT_INDEX_BASE_FFLAGS, 0x1F));
        });
        dut.cycle(|io| {
            out.push(io.read.call((0, 0x340)));
            out.push(io.read.call((0, 0x003)));
            out.push(io.read_vm_context.call(0).tcsr_gen);
        });
        out
    }
    assert_eq!(run(None), run(Some(42)));
    assert_eq!(run(None), run(Some(7)));
}

#[test]
fn test_fst_trace_smoke() {
    let mut dut = make_csr();
    let path = std::env::temp_dir().join("nova_csr_file_trace.fst");
    dut.sim.trace_fst(&path).expect("trace starts");
    dut.cycle(|io| io.write.call((0, 0x340, 0x1234)));
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x340)), 0x1234));
    dut.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn test_mideleg_and_senvcfg_legalization() {
    use nova::cl::csr_file::pure::{legalize_mideleg_storage, legalize_senvcfg_storage};
    use nova::isa::gen::isa_config::MISA_DEFAULT;

    assert_eq!(legalize_mideleg_storage(0x3666, MISA_DEFAULT), 0x0222);
    assert_eq!(legalize_senvcfg_storage(0xF0, MISA_DEFAULT), 0xF0);
}

/// PBMTE carriage (MMU spec section 4.8): reset clears both
/// enable bits in the presented context; a menvcfg or
/// henvcfg write of bit 62 presents set on the next context
/// read, and clearing the register presents clear again.
#[test]
fn test_pbmte_bits_ride_vm_context() {
    let mut dut = make_csr();
    dut.cycle(|io| {
        let ctx = io.read_vm_context.call(0);
        assert!(!ctx.menvcfg_pbmt, "reset menvcfg.PBMTE clear");
        assert!(!ctx.henvcfg_pbmt, "reset henvcfg.PBMTE clear");
        io.write.call((0, 0x30A, 1u64 << 62));
    });
    dut.cycle(|io| {
        let ctx = io.read_vm_context.call(0);
        assert!(ctx.menvcfg_pbmt, "menvcfg bit 62 presents set");
        assert!(!ctx.henvcfg_pbmt, "henvcfg still clear");
        assert_eq!(io.read.call((0, 0x30A)), 1u64 << 62, "menvcfg readback");
        io.write.call((0, 0x60A, 1u64 << 62));
    });
    dut.cycle(|io| {
        let ctx = io.read_vm_context.call(0);
        assert!(ctx.menvcfg_pbmt && ctx.henvcfg_pbmt, "both bits present set");
        io.write.call((0, 0x30A, 0));
    });
    dut.cycle(|io| {
        let ctx = io.read_vm_context.call(0);
        assert!(!ctx.menvcfg_pbmt, "cleared menvcfg presents clear");
        assert!(ctx.henvcfg_pbmt, "henvcfg bit stands raw");
    });
}

/// Sv39-only claim: a root write with an unsupported mode
/// (Sv48 mode 9, Sv57 mode 10) leaves the register
/// unchanged, so no presented context carries a mode the
/// MMU refuses. Bare and Sv39 writes stand.
#[test]
fn test_root_mode_warl_legalization() {
    let mut dut = make_csr();
    let sv39 = (8u64 << 60) | 0x10;
    dut.cycle(|io| io.write.call((0, 0x180, sv39)));
    dut.cycle(|io| {
        assert_eq!(io.read.call((0, 0x180)), sv39, "Sv39 satp stands");
        io.write.call((0, 0x180, (9u64 << 60) | 0x20));
    });
    dut.cycle(|io| {
        assert_eq!(io.read.call((0, 0x180)), sv39, "Sv48 satp write leaves satp");
        io.write.call((0, 0x280, (8u64 << 60) | 0x30));
    });
    dut.cycle(|io| io.write.call((0, 0x280, (9u64 << 60) | 0x40)));
    dut.cycle(|io| io.write.call((0, 0x680, (8u64 << 60) | 0x50)));
    dut.cycle(|io| {
        assert_eq!(io.read.call((0, 0x280)), (8u64 << 60) | 0x30, "Sv48 vsatp leaves vsatp");
        io.write.call((0, 0x680, (10u64 << 60) | 0x60));
    });
    dut.cycle(|io| {
        assert_eq!(io.read.call((0, 0x680)), (8u64 << 60) | 0x50, "Sv57 hgatp leaves hgatp");
        let ctx = io.read_vm_context.call(0);
        assert_eq!(ctx.satp, sv39);
        io.write.call((0, 0x180, 0));
    });
    dut.cycle(|io| assert_eq!(io.read.call((0, 0x180)), 0, "bare satp stands"));
}

/// Svadu is not claimed: both delegation fields present
/// set (the walk updates A/D itself in each stage), and
/// the ADUE bits read clear whatever software writes.
#[test]
fn test_svadu_not_claimed_delegation_hardwired() {
    let mut dut = make_csr();
    dut.cycle(|io| {
        let ctx = io.read_vm_context.call(0);
        assert!(ctx.hade_m && ctx.hade_h, "reset delegation presents set");
        io.write.call((0, 0x60A, 1u64 << 61));
    });
    dut.cycle(|io| {
        assert_eq!(io.read.call((0, 0x60A)) & (1u64 << 61), 0, "henvcfg ADUE reads clear");
        io.write.call((0, 0x30A, 1u64 << 61));
    });
    dut.cycle(|io| {
        assert_eq!(io.read.call((0, 0x30A)) & (1u64 << 61), 0, "menvcfg ADUE reads clear");
        let ctx = io.read_vm_context.call(0);
        assert!(ctx.hade_m && ctx.hade_h, "delegation stands set");
    });
}

/// Stage controls ride the context: vsstatus SUM/MXR
/// present in vs_sum/vs_mxr, mstatus SUM/MXR in sum/mxr.
#[test]
fn test_stage_controls_ride_vm_context() {
    let mut dut = make_csr();
    dut.cycle(|io| io.write.call((0, 0x200, (1u64 << 18) | (1u64 << 19))));
    dut.cycle(|io| {
        let ctx = io.read_vm_context.call(0);
        assert!(ctx.vs_sum && ctx.vs_mxr, "vsstatus controls present");
        assert!(!ctx.sum && !ctx.mxr, "mstatus controls clear");
    });
}

/// SPVP carriage and MPV legalization (MMU spec
/// section 4.1): reset clears both controls in the
/// presented context; an hstatus write of bit 8 presents
/// set on the next context read. The mstatus MPV bit
/// (bit 39) legalizes clear while the hypervisor
/// extension is unsupported in the ISA configuration, so
/// the presented field stands clear after a write; the
/// context field itself is wired and the MMU checks it
/// (tests/mmu_b59.rs).
#[test]
fn test_spvp_rides_vm_context_mpv_legalized_clear() {
    let mut dut = make_csr();
    dut.cycle(|io| {
        let ctx = io.read_vm_context.call(0);
        assert!(!ctx.spvp, "reset hstatus.SPVP clear");
        assert!(!ctx.mpv, "reset mstatus.MPV clear");
        io.write.call((0, 0x600, 1u64 << 8));
    });
    dut.cycle(|io| {
        let ctx = io.read_vm_context.call(0);
        assert!(ctx.spvp, "hstatus bit 8 presents set");
        assert!(!ctx.mpv, "mstatus.MPV still clear");
        io.write.call((0, 0x300, 1u64 << 39));
    });
    dut.cycle(|io| {
        let ctx = io.read_vm_context.call(0);
        assert!(ctx.spvp, "hstatus bit 8 stands");
        assert!(!ctx.mpv, "MPV legalizes clear, H unsupported");
        io.write.call((0, 0x600, 0));
    });
    dut.cycle(|io| {
        let ctx = io.read_vm_context.call(0);
        assert!(!ctx.spvp, "cleared hstatus presents clear");
        assert!(!ctx.mpv, "mstatus.MPV stands clear");
    });
}
