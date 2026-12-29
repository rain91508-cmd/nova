use nova::cl::bimodal_v2::BimodalV2CL;
use nova::cl::params::FT_SIZE_SLOTS;
use nova::cl::types::{CPredFillReqV2, CPredTrainReqV2, CPredWindowReq};
use ratchet::{bind, Caller, Sim};

#[test]
fn bimodal_l2_window_reads_counters_and_defers_training_on_shared_port() {
    type L2 = BimodalV2CL<8192, 2, 1, 8, 32, true, 4>;
    let mut sim = Sim::new();
    let bimodal = sim.add_named("l2", L2::construct());
    let mut fill = Caller::unbound();
    let mut read = Caller::unbound();
    let mut train = Caller::unbound();
    bind(&mut fill, &bimodal, L2::fill_req_ref());
    bind(&mut read, &bimodal, L2::window_at_ref());
    bind(&mut train, &bimodal, L2::train_req_ref());
    sim.declare_external(&fill);
    sim.declare_external(&read);
    sim.declare_external(&train);
    sim.elaborate().expect("elaborate L2 bimodal");

    sim.tick_with(|| {
        for (key, value) in [(0x1000, 3), (0x1002, 2), (0x101e, 1)] {
            fill.call(CPredFillReqV2 { key, value, ghr: 5 });
        }
    });

    let mut window = CPredWindowReq {
        keys: core::array::from_fn(|slot| 0x1000 + 2 * slot as u64),
        count: FT_SIZE_SLOTS,
        ghr: 5,
    };
    let expected = [3, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
    sim.tick_with(|| assert_eq!(read.call(window).counters, expected));
    sim.tick();
    let perf = bimodal.borrow().perf.get();
    assert_eq!(perf.port_reads, 16);
    assert_eq!(perf.port_read_accesses, 16);
    assert_eq!(perf.port_read_collisions, 0);
    assert_eq!(
        perf.bank_reads.iter().filter(|&&reads| reads == 1).count(),
        16
    );

    window.ghr = 37;
    sim.tick_with(|| {
        train.call(CPredTrainReqV2 {
            key: 0x1000,
            taken: false,
            ckpt_idx: 0,
        });
        assert_eq!(read.call(window).counters, expected);
    });
    // Next tick commits the conflicting read+train (deferring train into train_buf)
    // and reads through the bypass buffer in the same cycle.
    window.count = 2;
    sim.tick_with(|| {
        let counters = read.call(window).counters;
        assert_eq!(counters[..2], [2, 2]);
        assert_eq!(counters[2..], [0; FT_SIZE_SLOTS - 2]);
    });
    let perf = bimodal.borrow().perf.get();
    assert_eq!(perf.port_read_accesses, 32);
    assert_eq!(perf.port_rmw_reads, 1);
    assert_eq!(perf.port_rw_conflicts, 1);
    assert_eq!(perf.port_writes_landed, 0);

    // First idle tick commits the bypass read (bank 0 busy); second drains train_buf.
    sim.tick();
    assert_eq!(bimodal.borrow().perf.get().bypass_hits, 1);
    assert_eq!(bimodal.borrow().perf.get().port_writes_landed, 0);

    sim.tick();
    assert_eq!(bimodal.borrow().perf.get().port_writes_landed, 1);
    sim.tick_with(|| assert_eq!(read.call(window).counters[..2], [2, 2]));
    sim.tick();
    assert_eq!(bimodal.borrow().perf.get().bypass_hits, 1);
}
