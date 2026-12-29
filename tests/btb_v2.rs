//! Block-level tests for BTBBankV2 & BTBv2, converted from
//! `o3-block-tests/BPredUnitV2/test_btb_v2_cl.py` and `test_btb_v2_ports.py`.

use nova::cl::btb_bank_v2::{
    pure as bank_pure, BTBBankV2, BTB_V2_TYPE_CALL, BTB_V2_TYPE_COND, BTB_V2_TYPE_DIRECT,
    BTB_V2_TYPE_INDIRECT, BTB_V2_TYPE_RETURN,
};
use nova::cl::btb_v2::{pure as btb_pure, BTBTargetedClearPair, BTBv2};
use nova::cl::params::{FT_SIZE, FT_SIZE_SLOTS};
use nova::cl::types::{
    BTBFixedWindowReq, BTBFlushReq, BTBUpdateReqV2, BTBWindowRecord, BTBWindowReq, BTBWindowResp, BranchType,
};
use ratchet::{bind, Caller, CompHandle, Sim};

const SLOTS: usize = FT_SIZE_SLOTS;

#[derive(Clone)]
struct BankIo {
    window_req: Caller<BTBWindowReq, BTBWindowResp<SLOTS>>,
    committed_window: Caller<u64, BTBWindowResp<SLOTS>>,
    agrees_committed: Caller<BTBUpdateReqV2, bool>,
    update_req: Caller<BTBUpdateReqV2, ()>,
    fill_req: Caller<BTBWindowResp<SLOTS>, ()>,
}

impl BankIo {
    fn external<
        const NS: usize, const BS: usize, const W: usize, const TB: usize, const NB: usize,
    >(
        sim: &mut Sim,
        bank: &CompHandle<BTBBankV2<NS, BS, W, TB, FT_SIZE, SLOTS, { SLOTS + 1 }, NB>>,
    ) -> Self {
        type Bank<const S: usize, const B: usize, const WW: usize, const T: usize, const N: usize> =
            BTBBankV2<S, B, WW, T, FT_SIZE, SLOTS, { SLOTS + 1 }, N>;
        let mut io = Self {
            window_req: Caller::unbound(),
            committed_window: Caller::unbound(),
            agrees_committed: Caller::unbound(),
            update_req: Caller::unbound(),
            fill_req: Caller::unbound(),
        };
        bind(&mut io.window_req, bank, Bank::<NS, BS, W, TB, NB>::window_req_ref());
        bind(&mut io.committed_window, bank, Bank::<NS, BS, W, TB, NB>::committed_window_ref());
        bind(&mut io.agrees_committed, bank, Bank::<NS, BS, W, TB, NB>::agrees_committed_ref());
        bind(&mut io.update_req, bank, Bank::<NS, BS, W, TB, NB>::update_req_ref());
        bind(&mut io.fill_req, bank, Bank::<NS, BS, W, TB, NB>::fill_req_ref());
        sim.declare_external(&io.window_req);
        sim.declare_external(&io.committed_window);
        sim.declare_external(&io.agrees_committed);
        sim.declare_external(&io.update_req);
        sim.declare_external(&io.fill_req);
        io
    }
}

struct ArrayHarness<
    const NS: usize = 16,
    const BS: usize = 16,
    const W: usize = 4,
    const TB: usize = 16,
    const NB: usize = 1,
> {
    sim: Sim,
    _top: CompHandle<BTBv2<NS, BS, W, TB, FT_SIZE, SLOTS, { SLOTS + 1 }, NB>>,
    banks: Vec<CompHandle<BTBBankV2<NS, BS, W, TB, FT_SIZE, SLOTS, { SLOTS + 1 }, NB>>>,
    bank_io: Vec<BankIo>,
    flush_all: Caller<BTBFlushReq, ()>,
    clear: Caller<u64, ()>,
}

impl<const NS: usize, const BS: usize, const W: usize, const TB: usize, const NB: usize>
    ArrayHarness<NS, BS, W, TB, NB>
{
    fn new(seed: Option<u64>) -> Self {
        type Top<const S: usize, const B: usize, const WW: usize, const T: usize, const N: usize> =
            BTBv2<S, B, WW, T, FT_SIZE, SLOTS, { SLOTS + 1 }, N>;

        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let top = Top::<NS, BS, W, TB, NB>::build(&mut sim, "btb");
        let banks: Vec<_> = top.borrow().banks.clone();
        let bank_io = banks.iter().map(|bank| BankIo::external(&mut sim, bank)).collect();
        let mut flush_all = Caller::unbound();
        bind(&mut flush_all, &top, Top::<NS, BS, W, TB, NB>::flush_req_ref());
        sim.declare_external(&flush_all);
        let mut clear = Caller::unbound();
        bind(&mut clear, &top, Top::<NS, BS, W, TB, NB>::clear_req_ref());
        sim.declare_external(&clear);
        sim.elaborate().expect("elaborate BTBv2");
        ArrayHarness {
            sim,
            _top: top,
            banks,
            bank_io,
            flush_all,
            clear,
        }
    }

    fn bank_of(&self, pc: u64) -> usize {
        btb_pure::bank_of(pc, FT_SIZE as u64, NS, NB)
    }

    fn cycle(&mut self, f: impl FnOnce(&[BankIo], &Caller<BTBFlushReq, ()>)) {
        let bios = self.bank_io.clone();
        let flush = self.flush_all.clone();
        let mut f = Some(f);
        self.sim.tick_with(|| {
            if let Some(f) = f.take() {
                f(&bios, &flush);
            }
        });
    }

    fn tick_reset(&mut self) {
        self.sim.tick_reset();
    }

    fn read(&mut self, pc: u64) -> BTBWindowResp<SLOTS> {
        let b = self.bank_of(pc);
        let mut out = BTBWindowResp::default();
        self.cycle(|bios, _| {
            out = bios[b].window_req.call(BTBWindowReq { start_pc: pc, tid: 0 });
        });
        out
    }

    fn install_key(&mut self, key: u64, target: u64, br_type: BranchType) {
        let b = self.bank_of(key);
        self.cycle(|bios, _| {
            bios[b].update_req.call(BTBUpdateReqV2 {
                valid: true,
                key,
                target,
                tid: 0,
                br_type,
                is_call: br_type == BranchType::CallDirect,
                is_return: br_type == BranchType::Return,
                is_indirect: br_type == BranchType::CallIndirect
                    || br_type == BranchType::IndirectCond
                    || br_type == BranchType::IndirectUncond,
                is_uncond: br_type == BranchType::DirectUncond
                    || br_type == BranchType::CallDirect,
            });
        });
    }

    fn total_port_defer_cycles(&self) -> u64 {
        self.banks.iter().map(|b| b.borrow().port_defer_cycles.get()).sum()
    }
}

fn mk_upd_slot(base: u64, off: u64, target: u64) -> BTBUpdateReqV2 {
    BTBUpdateReqV2 {
        valid: true,
        key: base + 2 * off,
        target,
        tid: 0,
        br_type: BranchType::DirectUncond,
        is_call: false,
        is_return: false,
        is_indirect: false,
        is_uncond: true,
    }
}

// ---- Storage laws (test_btb_v2_cl.py) ----

#[test]
fn test_window_read_empty_and_populated() {
    let mut dut = ArrayHarness::<16, 16, 4, 16, 1>::new(None);
    let empty = dut.read(0x2ABC);
    assert_eq!(empty.window_base, 0x2AA0);
    assert_eq!(empty.count, 0);

    let base = 0x1000u64;
    for off in [0u64, 3, 7] {
        dut.install_key(base + 2 * off, 0x9000 + off, BranchType::DirectUncond);
    }
    let resp = dut.read(base + 5);
    assert_eq!(resp.window_base, base);
    assert_eq!(resp.count, 3);
    let offs: Vec<u8> = resp.records[..resp.count].iter().map(|r| r.offset).collect();
    assert_eq!(offs, vec![0, 3, 7]);
}

#[test]
fn test_window_index_is_window_number_modulo_num_sets() {
    let mut dut = ArrayHarness::<16, 16, 4, 16, 1>::new(None);
    dut.install_key(bank_pure::last2byte_key(0x000, true), 0xA000, BranchType::DirectUncond);
    dut.install_key(bank_pure::last2byte_key(0x100, true), 0xB000, BranchType::DirectUncond);
    assert_eq!(dut.read(0x000).records[0].target, 0xA000);
    assert_eq!(dut.read(0x100).records[0].target, 0xB000);
    assert_eq!(btb_pure::global_set_of(0x000, FT_SIZE as u64, 16), 0);
    assert_eq!(btb_pure::global_set_of(0x100, FT_SIZE as u64, 16), 8);
    assert_eq!(btb_pure::global_set_of(0x1E0, FT_SIZE as u64, 16), 15);
}

#[test]
fn test_aliasing_windows_distinguished_by_tag() {
    let mut dut = ArrayHarness::<16, 16, 4, 16, 1>::new(None);
    dut.install_key(bank_pure::last2byte_key(0x000, true), 0xA000, BranchType::DirectUncond);
    dut.install_key(bank_pure::last2byte_key(0x200, true), 0xB000, BranchType::DirectUncond);
    assert_eq!(dut.read(0x000).records[0].target, 0xA000);
    assert_eq!(dut.read(0x200).records[0].target, 0xB000);
}

#[test]
fn test_last2byte_key_separates_2b_and_4b_at_same_start() {
    let mut dut = ArrayHarness::<16, 16, 4, 16, 1>::new(None);
    let group = 0x2808u64;
    dut.install_key(bank_pure::last2byte_key(group, false), 0xAA, BranchType::DirectUncond);
    dut.install_key(bank_pure::last2byte_key(group, true), 0xBB, BranchType::DirectUncond);
    let resp = dut.read(group);
    assert_eq!(resp.count, 2);
    assert_eq!((resp.records[0].offset, resp.records[0].target), (4, 0xAA));
    assert_eq!((resp.records[1].offset, resp.records[1].target), (5, 0xBB));
}

#[test]
fn test_all_16_slots_and_reinstall_in_place_at_full_pool() {
    let mut dut = ArrayHarness::<1, 1, 2, 16, 1>::new(None);
    let base = 0x7000u64;
    for chunk in 0..2usize {
        dut.cycle(|bios, _| {
            for k in 0..8usize {
                let off = (chunk * 8 + k) as u64;
                bios[0].update_req.call(mk_upd_slot(base, off, 0x2000 + 4 * off));
            }
        });
    }
    let resp = dut.read(base);
    assert_eq!(resp.count, SLOTS);
    let way = (0..2usize)
        .find(|&w| dut.banks[0].borrow().ways[0][w].valid)
        .expect("allocated way");
    let slot5_before = dut.banks[0].borrow().records[0][way][5].slot;
    assert!(slot5_before >= 1);

    // Full pool (16/16 used): same-slot reinstall must reuse its slot in place!
    dut.install_key(base + 10, 0x9999, BranchType::DirectUncond);
    let after = dut.read(base);
    assert_eq!(after.count, SLOTS);
    assert_eq!(after.records[5].target, 0x9999);
    assert_eq!(dut.banks[0].borrow().records[0][way][5].slot, slot5_before);
}

#[test]
fn test_evicting_slot_consumer_frees_pool_slots() {
    let mut dut = ArrayHarness::<1, 1, 2, 16, 1>::new(None);
    let a = 0x000u64;
    let b = 0x020u64;
    for chunk in 0..2usize {
        dut.cycle(|bios, _| {
            for k in 0..8usize {
                let off = (chunk * 8 + k) as u64;
                bios[0].update_req.call(mk_upd_slot(a, off, 0xA000 + off));
            }
        });
    }
    assert_eq!(dut.read(a).count, SLOTS);
    dut.install_key(bank_pure::last2byte_key(b, true), 0xBEEF, BranchType::DirectUncond);
    let rb = dut.read(b);
    assert_eq!(rb.count, 1);
    assert_eq!(rb.records[0].target, 0xBEEF);
    assert_eq!(dut.read(a).count, 0);
}

#[test]
fn test_return_consumes_no_target_slot_cond_consumes_one() {
    assert_eq!(BTB_V2_TYPE_COND, BranchType::DirectCond);
    assert_eq!(BTB_V2_TYPE_DIRECT, BranchType::DirectUncond);
    assert_eq!(BTB_V2_TYPE_CALL, BranchType::CallDirect);
    assert_eq!(BTB_V2_TYPE_INDIRECT, BranchType::CallIndirect);
    assert_eq!(BTB_V2_TYPE_RETURN, BranchType::Return);

    let mut dut = ArrayHarness::<1, 1, 1, 16, 1>::new(None);
    dut.install_key(0x4000, 0xBEEF, BranchType::Return);
    let rr = dut.read(0x4000);
    assert_eq!(rr.count, 1);
    assert_eq!(rr.records[0].target, 0);
    assert!(!dut.banks[0].borrow().records[0][0][0].is_valid);
    assert_eq!(dut.banks[0].borrow().records[0][0][0].slot, 0);

    dut.install_key(0x4004, 0xC0DE, BranchType::DirectCond);
    let cr = dut.read(0x4000);
    assert_eq!(cr.count, 2);
    assert_eq!(cr.records[1].target, 0xC0DE);
    assert!(dut.banks[0].borrow().records[0][0][2].slot >= 1);
}

#[test]
fn test_same_window_coalescing_and_sibling_preservation() {
    let mut dut = ArrayHarness::<16, 16, 4, 16, 1>::new(None);
    let base = 0x7000u64;
    dut.cycle(|bios, _| {
        bios[0].update_req.call(mk_upd_slot(base, 1, 0x01));
        bios[0].update_req.call(mk_upd_slot(base, 5, 0x05));
        bios[0].update_req.call(mk_upd_slot(base, 9, 0x09));
    });
    let r = dut.read(base);
    assert_eq!(r.count, 3);
    assert_eq!(
        r.records[..3]
            .iter()
            .map(|x| (x.offset, x.target))
            .collect::<Vec<_>>(),
        vec![(1, 0x01), (5, 0x05), (9, 0x09)]
    );
    // Way hit adds a sibling without touching existing records.
    dut.install_key(base + 24, 0x12, BranchType::DirectUncond);
    let r2 = dut.read(base);
    assert_eq!(r2.count, 4);
}

// ---- Per-bank port bounds & fill priority (test_btb_v2_ports.py) ----

#[test]
fn test_second_group_same_bank_defers_and_lands_next_cycle() {
    let mut dut = ArrayHarness::<16, 16, 4, 16, 1>::new(None);
    let w0 = 0x1000u64;
    let w2 = 0x1040u64;
    dut.cycle(|bios, _| {
        bios[0].update_req.call(mk_upd_slot(w0, 1, 0x9000));
        bios[0].update_req.call(mk_upd_slot(w2, 1, 0x9002));
    });
    // Cycle 1: W0 landed, W2 deferred (check both in the same cycle!).
    dut.cycle(|bios, _| {
        assert_eq!(bios[0].committed_window.call(w0).count, 1);
        assert_eq!(bios[0].committed_window.call(w2).count, 0);
    });
    assert_eq!(dut.total_port_defer_cycles(), 1);
    // Cycle 2: W2 lands!
    dut.cycle(|bios, _| {
        assert_eq!(bios[0].committed_window.call(w2).count, 1);
    });
    assert_eq!(dut.total_port_defer_cycles(), 1);
}

#[test]
fn test_two_groups_in_two_banks_both_land_in_one_cycle() {
    let mut dut = ArrayHarness::<16, 8, 4, 16, 2>::new(None);
    let w0 = 0x1000u64;
    let w1 = 0x1020u64;
    let b0 = dut.bank_of(w0);
    let b1 = dut.bank_of(w1);
    assert_ne!(b0, b1);
    dut.cycle(|bios, _| {
        bios[b0].update_req.call(mk_upd_slot(w0, 1, 0x9000));
        bios[b1].update_req.call(mk_upd_slot(w1, 1, 0x9001));
    });
    dut.cycle(|bios, _| {
        assert_eq!(bios[b0].committed_window.call(w0).count, 1);
        assert_eq!(bios[b1].committed_window.call(w1).count, 1);
    });
    assert_eq!(dut.total_port_defer_cycles(), 0);
}

#[test]
fn test_busy_bank_refuses_its_own_read_sibling_still_accepts() {
    let mut dut = ArrayHarness::<16, 8, 4, 16, 2>::new(None);
    let w0 = 0x1000u64;
    let w1 = 0x1020u64;
    let b0 = dut.bank_of(w0);
    let b1 = dut.bank_of(w1);
    dut.cycle(|bios, _| {
        bios[b0].update_req.call(mk_upd_slot(w0, 1, 0x9000));
        bios[b1].update_req.call(mk_upd_slot(w1, 1, 0x9001));
    });
    dut.cycle(|bios, _| {
        assert!(bios[b0].window_req.rdy());
        assert!(bios[b1].window_req.rdy());
        assert_eq!(
            bios[b0]
                .window_req
                .call(BTBWindowReq { start_pc: w0, tid: 0 })
                .count,
            1
        );
        assert!(!bios[b0].window_req.rdy());
        assert!(bios[b1].window_req.rdy());
        assert_eq!(
            bios[b1]
                .window_req
                .call(BTBWindowReq { start_pc: w1, tid: 0 })
                .count,
            1
        );
        assert!(!bios[b1].window_req.rdy());
    });
    dut.cycle(|bios, _| {
        assert!(bios[b0].window_req.rdy());
        assert!(bios[b1].window_req.rdy());
    });
}

#[test]
fn test_fill_carries_9_records_and_full_install_queue_cannot_block_fill() {
    let mut dut = ArrayHarness::<16, 16, 4, 16, 1>::new(None);
    let w0 = 0x1000u64;
    let mut fill = BTBWindowResp {
        window_base: w0,
        records: [BTBWindowRecord::default(); SLOTS],
        count: 9,
    };
    for off in 0..9usize {
        fill.records[off] = BTBWindowRecord {
            valid: true,
            offset: off as u8,
            target: 0x9000 + 0x10 * off as u64,
            br_type: BranchType::DirectUncond,
            is_call: false,
            is_return: false,
            is_indirect: false,
            is_uncond: true,
        };
    }
    dut.cycle(|bios, _| {
        for off in 0..8u64 {
            bios[0].update_req.call(mk_upd_slot(0x1020, off, 0x8000 + off));
        }
        assert!(!bios[0].update_req.rdy());
        assert!(bios[0].fill_req.rdy());
        bios[0].fill_req.call(fill);
        assert!(!bios[0].fill_req.rdy());
    });
    // Cycle 1: fill wins write port; 0x1020 installs wait.
    dut.cycle(|bios, _| {
        assert_eq!(bios[0].committed_window.call(w0).count, 9);
        assert_eq!(bios[0].committed_window.call(0x1020).count, 0);
        assert!(bios[0].fill_req.rdy());
    });
    // Cycle 2: deferred 0x1020 group lands.
    assert_eq!(dut.read(0x1020).count, 8);
}

#[test]
#[should_panic(expected = "misrouted")]
fn test_misrouted_read_panics() {
    let mut dut = ArrayHarness::<16, 4, 4, 16, 4>::new(None);
    let owner = dut.bank_of(0x1000);
    let wrong = (owner + 1) % 4;
    dut.cycle(|bios, _| {
        let _ = bios[wrong]
            .window_req
            .call(BTBWindowReq { start_pc: 0x1000, tid: 0 });
    });
}

#[test]
fn test_targeted_clear_commits_after_read_and_preserves_siblings() {
    let mut dut = ArrayHarness::<16, 8, 4, 16, 2>::new(None);
    let base = 0x1020;
    let key = base + 2;
    let bank = dut.bank_of(key);
    dut.install_key(key, 0x8000, BranchType::DirectUncond);
    dut.install_key(base + 4, 0x9000, BranchType::DirectUncond);

    let clear = dut.clear.clone();
    dut.cycle(|_, _| clear.call(key));
    assert_eq!(dut.read(base).count, 2);
    let response = dut.read(base);
    assert_eq!(response.count, 1);
    assert_eq!(response.records[0].offset, 2);
    assert_eq!(response.records[0].target, 0x9000);

    dut.cycle(|bios, _| {
        assert_eq!(bios[bank].committed_window.call(base).count, 1);
        clear.call(base + 4);
    });
    assert_eq!(dut.read(base).count, 1);
    assert_eq!(dut.read(base).count, 0);
}

#[test]
fn test_targeted_clear_expires_when_a_prediction_misses_in_its_bank() {
    let mut dut = ArrayHarness::<16, 8, 4, 16, 2>::new(None);
    let key = 0x1002;
    let miss = 0x1040;
    let bank = dut.bank_of(key);
    dut.install_key(key, 0x8000, BranchType::DirectUncond);

    let clear = dut.clear.clone();
    dut.cycle(|bios, _| {
        clear.call(key);
        assert_eq!(bios[bank].window_req.call(BTBWindowReq { start_pc: miss, tid: 0 }).count, 0);
        assert!(!bios[bank].window_req.rdy());
    });
    dut.sim.tick();
    assert_eq!(dut.read(key).records[0].target, 0x8000);
}

#[test]
fn test_targeted_clear_expires_on_offer_set_write_and_on_completion_bank_write() {
    let mut dut = ArrayHarness::<16, 16, 4, 16, 1>::new(None);
    let key = 0x1002;
    dut.install_key(key, 0x8000, BranchType::DirectUncond);
    let clear = dut.clear.clone();

    dut.cycle(|bios, _| {
        clear.call(key);
        bios[0].update_req.call(mk_upd_slot(0x1000, 2, 0x9000));
    });
    dut.sim.tick();
    assert_eq!(dut.read(key).count, 2);

    dut.cycle(|_, _| clear.call(key));
    dut.install_key(0x1040, 0xA000, BranchType::DirectUncond);
    assert_eq!(dut.read(key).count, 2);
    assert_eq!(dut.read(0x1040).records[0].target, 0xA000);
}

#[test]
fn test_targeted_clear_expires_on_same_key_agreeing_install_or_refill() {
    let mut dut = ArrayHarness::<16, 16, 4, 16, 1>::new(None);
    let key = 0x1002;
    let target = 0x8000;
    dut.install_key(key, target, BranchType::DirectUncond);
    let clear = dut.clear.clone();

    dut.cycle(|_, _| clear.call(key));
    dut.install_key(key, target, BranchType::DirectUncond);
    assert_eq!(dut.read(key).records[0].target, target);

    let mut refill = dut.read(key);
    refill.records[0].target = 0x9000;
    dut.cycle(|_, _| clear.call(key));
    dut.cycle(|bios, _| bios[0].fill_req.call(refill));
    assert_eq!(dut.read(key).records[0].target, 0x9000);
}

#[test]
fn test_targeted_clear_drops_at_flush_or_reset() {
    let mut dut = ArrayHarness::<16, 16, 4, 16, 1>::new(None);
    let key = 0x1002;
    let clear = dut.clear.clone();
    for reset in [false, true] {
        dut.install_key(key, 0x8000, BranchType::DirectUncond);
        dut.cycle(|_, _| clear.call(key));
        if reset {
            dut.tick_reset();
        } else {
            dut.cycle(|_, flush| flush.call(BTBFlushReq { valid: true }));
        }
        dut.install_key(key, 0x9000, BranchType::DirectUncond);
        assert_eq!(dut.read(key).records[0].target, 0x9000);
    }
}

const PAIR_BASE: u64 = 0x1060;
const PAIR_KEY: u64 = PAIR_BASE + 2;

#[derive(Clone)]
struct ClearPairIo {
    bank: [BankIo; 2],
    clear: Caller<u64, ()>,
    flush: [Caller<BTBFlushReq, ()>; 2],
}

struct ClearPairHarness {
    sim: Sim,
    io: ClearPairIo,
}

impl ClearPairHarness {
    fn new(seed: u64) -> Self {
        type L1 = BTBv2<16, 8, 4, 16, FT_SIZE, SLOTS, { SLOTS + 1 }, 2>;
        type L2 = BTBv2<32, 8, 4, 16, FT_SIZE, SLOTS, { SLOTS + 1 }, 4>;
        let mut sim = Sim::new();
        sim.set_sched_seed(seed);
        let l1 = L1::build(&mut sim, "l1");
        let l2 = L2::build(&mut sim, "l2");
        let l1_banks = l1.borrow().banks.clone();
        let l2_banks = l2.borrow().banks.clone();
        let pair = BTBTargetedClearPair::build(&mut sim, "clear_pair", &l1_banks, &l2_banks);
        // PAIR_KEY maps to distinct bank indices at these two geometries.
        let bank = [
            BankIo::external(&mut sim, &l1_banks[1]),
            BankIo::external(&mut sim, &l2_banks[3]),
        ];
        let mut clear = Caller::unbound();
        bind(&mut clear, &pair, BTBTargetedClearPair::clear_req_ref());
        sim.declare_external(&clear);
        let mut flush = [Caller::unbound(), Caller::unbound()];
        bind(&mut flush[0], &l1, L1::flush_req_ref());
        bind(&mut flush[1], &l2, L2::flush_req_ref());
        sim.declare_external(&flush[0]);
        sim.declare_external(&flush[1]);
        sim.elaborate().expect("elaborate paired BTB clear");
        Self { sim, io: ClearPairIo { bank, clear, flush } }
    }

    fn cycle(&mut self, action: impl FnOnce(&ClearPairIo)) {
        let inputs = self.io.clone();
        let mut action = Some(action);
        self.sim.tick_with(|| action.take().unwrap()(&inputs));
    }

    fn install(&mut self, levels: [bool; 2]) {
        self.cycle(|io| {
            for level in 0..2 {
                if levels[level] {
                    io.bank[level].update_req.call(mk_upd_slot(PAIR_BASE, 1, 0x8000));
                    io.bank[level].update_req.call(mk_upd_slot(PAIR_BASE, 2, 0x9000));
                }
            }
        });
    }

    fn counts(&mut self) -> [usize; 2] {
        let mut counts = [0; 2];
        self.cycle(|io| {
            for (count, bank) in counts.iter_mut().zip(&io.bank) {
                *count = bank.committed_window.call(PAIR_BASE).count;
            }
        });
        counts
    }
}

#[test]
fn paired_clear_writes_matched_levels_at_one_edge() {
    for (seed, levels) in [[true, true], [false, true], [true, false], [false, false]]
        .into_iter().enumerate()
    {
        let mut dut = ClearPairHarness::new(seed as u64);
        dut.install(levels);
        dut.cycle(|io| io.clear.call(PAIR_KEY));
        assert_eq!(dut.counts(), levels.map(|present| usize::from(present) * 2));
        assert_eq!(dut.counts(), levels.map(usize::from));
        dut.cycle(|io| {
            for (level, bank) in io.bank.iter().enumerate() {
                let remaining = bank.committed_window.call(PAIR_BASE);
                if levels[level] {
                    assert_eq!(remaining.records[0].offset, 2);
                    assert_eq!(remaining.records[0].target, 0x9000);
                }
            }
        });
    }
}

#[test]
fn paired_clear_cancels_when_either_bank_conflicts() {
    const OTHER_SET_SAME_BANK: u64 = PAIR_BASE + 4 * FT_SIZE as u64;
    for level in 0..2 {
        let mut dut = ClearPairHarness::new(level as u64 + 7);
        dut.install([true; 2]);

        dut.cycle(|io| {
            io.clear.call(PAIR_KEY);
            let response = io.bank[level].window_req.call(BTBWindowReq {
                start_pc: OTHER_SET_SAME_BANK, tid: 0,
            });
            assert_eq!(response.count, 0);
        });
        dut.sim.tick();
        assert_eq!(dut.counts(), [2, 2]);

        dut.cycle(|io| {
            io.clear.call(PAIR_KEY);
            io.bank[level].update_req.call(mk_upd_slot(PAIR_BASE, 2, 0xa000));
        });
        dut.sim.tick();
        assert_eq!(dut.counts(), [2, 2]);

        dut.cycle(|io| io.clear.call(PAIR_KEY));
        dut.cycle(|io| {
            io.bank[level].update_req.call(mk_upd_slot(OTHER_SET_SAME_BANK, 1, 0xb000));
        });
        assert_eq!(dut.counts(), [2, 2]);

        dut.cycle(|io| io.clear.call(PAIR_KEY));
        dut.cycle(|io| {
            io.bank[level].update_req.call(mk_upd_slot(PAIR_BASE, 1, 0x8000));
        });
        assert_eq!(dut.counts(), [2, 2]);

        dut.cycle(|io| io.clear.call(PAIR_KEY));
        dut.cycle(|io| {
            let mut fill = io.bank[level].committed_window.call(PAIR_BASE);
            fill.records[0].target = 0xc000;
            io.bank[level].fill_req.call(fill);
        });
        assert_eq!(dut.counts(), [2, 2]);

        dut.cycle(|io| io.clear.call(PAIR_KEY));
        dut.cycle(|io| io.flush[level].call(BTBFlushReq { valid: true }));
        let mut survived = [2, 2];
        survived[level] = 0;
        assert_eq!(dut.counts(), survived);
    }
}

#[test]
fn paired_clear_uses_read_first_ports_without_claiming_other_sets() {
    const OTHER_SET_SAME_BANK: u64 = PAIR_BASE + 4 * FT_SIZE as u64;
    let mut dut = ClearPairHarness::new(17);
    dut.install([true; 2]);

    dut.cycle(|io| {
        io.clear.call(PAIR_KEY);
        io.bank[0].update_req.call(mk_upd_slot(OTHER_SET_SAME_BANK, 1, 0x5000));
    });
    dut.cycle(|io| {
        for bank in &io.bank {
            let resp = bank.window_req.call(BTBWindowReq { start_pc: PAIR_BASE, tid: 0 });
            assert_eq!(resp.count, 2);
            assert_eq!(resp.records[0].target, 0x8000);
        }
        // An agreeing install to the sibling key consumes no write port.
        io.bank[1].update_req.call(mk_upd_slot(PAIR_BASE, 2, 0x9000));
    });
    assert_eq!(dut.counts(), [1, 1]);
}

#[test]
fn paired_clear_discards_a_same_set_successor_and_resets_its_token() {
    let mut dut = ClearPairHarness::new(21);
    dut.install([true; 2]);
    dut.cycle(|io| io.clear.call(PAIR_KEY));
    dut.cycle(|io| io.clear.call(PAIR_BASE + 4));
    assert_eq!(dut.counts(), [1, 1]);
    assert_eq!(dut.counts(), [1, 1]);

    dut.cycle(|io| io.clear.call(PAIR_BASE + 4));
    dut.sim.tick_reset();
    dut.install([true; 2]);
    assert_eq!(dut.counts(), [2, 2]);
}

#[test]
fn test_flush_broadcast_invalidates_all_banks() {
    let mut dut = ArrayHarness::<16, 8, 4, 16, 2>::new(None);
    let w0 = 0x1000u64;
    let w1 = 0x1020u64;
    let b0 = dut.bank_of(w0);
    let b1 = dut.bank_of(w1);
    dut.cycle(|bios, _| {
        bios[b0].update_req.call(mk_upd_slot(w0, 1, 0x9000));
        bios[b1].update_req.call(mk_upd_slot(w1, 1, 0x9001));
    });
    dut.cycle(|bios, flush| {
        assert_eq!(bios[b0].committed_window.call(w0).count, 1);
        assert_eq!(bios[b1].committed_window.call(w1).count, 1);
        flush.call(BTBFlushReq { valid: true });
    });
    dut.cycle(|bios, _| {
        assert_eq!(bios[b0].committed_window.call(w0).count, 0);
        assert_eq!(bios[b1].committed_window.call(w1).count, 0);
    });
}

#[test]
fn test_agrees_committed_and_reset_and_rerun() {
    let mut dut = ArrayHarness::<16, 16, 4, 16, 1>::new(None);
    let upd = mk_upd_slot(0x1000, 2, 0xDEAD);
    dut.cycle(|bios, _| bios[0].update_req.call(upd));
    dut.cycle(|bios, _| {
        assert!(bios[0].agrees_committed.call(upd));
        let mut wrong_tgt = upd;
        wrong_tgt.target = 0xBEEF;
        assert!(!bios[0].agrees_committed.call(wrong_tgt));
    });
    dut.tick_reset();
    assert_eq!(dut.read(0x1000).count, 0);
}

#[test]
fn test_schedule_seed_invariance() {
    fn run(seed: Option<u64>) -> (usize, usize, u64) {
        let mut dut = ArrayHarness::<16, 8, 4, 16, 2>::new(seed);
        let w0 = 0x1000u64;
        let w1 = 0x1020u64;
        let b0 = dut.bank_of(w0);
        let b1 = dut.bank_of(w1);
        dut.cycle(|bios, _| {
            bios[b0].update_req.call(mk_upd_slot(w0, 1, 0x9000));
            bios[b1].update_req.call(mk_upd_slot(w1, 2, 0x9001));
        });
        let r0 = dut.read(w0);
        let r1 = dut.read(w1);
        (r0.count, r1.count, r0.records[0].target)
    }
    assert_eq!(run(None), run(Some(42)));
    assert_eq!(run(None), run(Some(7)));
}

#[test]
fn test_fst_trace_smoke() {
    let mut dut = ArrayHarness::<16, 16, 4, 16, 1>::new(None);
    let path = std::env::temp_dir().join("nova_btb_v2_trace.fst");
    dut.sim.trace_fst(&path).expect("trace starts");
    dut.install_key(0x1004, 0x9000, BranchType::DirectUncond);
    let _ = dut.read(0x1000);
    dut.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
}


#[test]
fn fixed_window_preserves_absolute_slots_and_masks_the_replay_key() {
    type Bank = BTBBankV2<16, 16>;
    let mut sim = Sim::new();
    let bank = sim.add(Bank::construct(0));
    let mut install = Caller::unbound();
    let mut read = Caller::unbound();
    bind(&mut install, &bank, Bank::update_req_ref());
    bind(&mut read, &bank, Bank::fixed_window_req_ref());
    sim.declare_external(&install);
    sim.declare_external(&read);
    sim.elaborate().unwrap();

    sim.tick_with(|| {
        for slot in [2, 9, 13] {
            install.call(mk_upd_slot(0x1000, slot, 0x2000 + slot));
        }
    });
    sim.tick_with(|| {
        let window = read.call(BTBFixedWindowReq {
            start_pc: 0x100c,
            suppress_start: false,
        });
        assert_eq!(window.slots_valid, (1 << 9) | (1 << 13));
        assert!(!window.records[2].valid);
        assert_eq!(window.records[9].target, 0x2009);
        assert_eq!(window.records[13].target, 0x200d);
    });
    sim.tick_with(|| {
        let window = read.call(BTBFixedWindowReq {
            start_pc: 0x1012,
            suppress_start: true,
        });
        assert_eq!(window.slots_valid, 1 << 13);
        assert_eq!(window.records[13].offset, 13);
    });
    sim.tick_with(|| {
        let window = read.call(BTBFixedWindowReq {
            start_pc: 0x1012,
            suppress_start: false,
        });
        assert_eq!(window.slots_valid, (1 << 9) | (1 << 13));
    });
}
