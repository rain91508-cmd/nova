//! TlbiControllerCL smoke test (B60). The directed barrier
//! cases live in tests/mmu_b60.rs.

use nova::cl::tlbi_controller::{TidSinkCL, TlbiControllerCL};
use ratchet::{bind, Caller, Sim};

#[test]
fn barrier_completes_only_after_all_sync_reports() {
    let mut sim = Sim::new();
    let dut = sim.add_named("tlbi", TlbiControllerCL::<1>::construct());
    let squash = sim.add_named("squash", TidSinkCL::construct());
    let lsq_inv = sim.add_named("lsq_inv", TidSinkCL::construct());
    let mmu_inv = sim.add_named("mmu_inv", TidSinkCL::construct());
    let complete = sim.add_named("complete", TidSinkCL::construct());
    {
        let mut d = dut.borrow_mut();
        bind(&mut d.tlbi_squash, &squash, TidSinkCL::recv_ref());
        bind(&mut d.lsq_tlbi_inv, &lsq_inv, TidSinkCL::recv_ref());
        bind(&mut d.mmu_tlbi_inv, &mmu_inv, TidSinkCL::recv_ref());
        bind(&mut d.tlbi_complete, &complete, TidSinkCL::recv_ref());
    }
    let mut req = Caller::unbound();
    let mut squash_done = Caller::unbound();
    let mut lsq_sync = Caller::unbound();
    let mut sweep_done = Caller::unbound();
    bind(&mut req, &dut, TlbiControllerCL::<1>::tlbi_req_ref());
    bind(
        &mut squash_done,
        &dut,
        TlbiControllerCL::<1>::tlbi_squash_done_ref(),
    );
    bind(
        &mut lsq_sync,
        &dut,
        TlbiControllerCL::<1>::lsq_tlbi_sync_comp_ref(),
    );
    bind(
        &mut sweep_done,
        &dut,
        TlbiControllerCL::<1>::mmu_tlbi_sweep_done_ref(),
    );
    sim.declare_external(&req);
    sim.declare_external(&squash_done);
    sim.declare_external(&lsq_sync);
    sim.declare_external(&sweep_done);
    sim.elaborate().expect("elaborate TlbiControllerCL");

    let r = req.clone();
    sim.tick_with(|| r.call(0));
    sim.tick();
    sim.tick();
    assert_eq!(squash.borrow().count, 1);
    assert_eq!(lsq_inv.borrow().count, 1);
    assert_eq!(mmu_inv.borrow().count, 1);
    assert_eq!(complete.borrow().count, 0);
    let a = squash_done.clone();
    let b = lsq_sync.clone();
    let d = sweep_done.clone();
    sim.tick_with(|| {
        a.call(0);
        b.call(0);
        d.call(0);
    });
    sim.tick();
    sim.tick();
    assert_eq!(complete.borrow().count, 1);
}
