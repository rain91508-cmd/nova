//! Phase 1J standalone acceptance tests for `ICacheTraceMetaCL` (ICache §§3, 4.8a–b).

use nova::cl::icache_v2::{
    ICacheCheckAccessReq, ICacheMetaInstallReq, ICacheTraceMetaCL,
};
use nova::cl::types::{ICacheCheckStatus, ICacheMaskSetReq, IcInvReq};
use ratchet::Sim;

#[test]
fn check_only_no_data_read_or_miss_alloc_mask_or_and_aliases() {
    let mut sim = Sim::new();
    let ic = sim.add(ICacheTraceMetaCL::<64, 4>::construct());
    sim.elaborate().unwrap();

    // Check-only miss: NO data read, NO miss alloc.
    let m = ic.borrow_mut().access_lookup(ICacheCheckAccessReq {
        valid: true,
        check_only: true,
        set: 3,
        paddr_line: 0x8000_1000,
        window_half: 0,
        fault: false,
    });
    assert_eq!(m.ext.status, ICacheCheckStatus::CheckMiss);
    assert!(!m.read_data_array && !m.alloc_miss && !m.ext.line_ref.valid);

    // Fault on check-only returns Fault, no data read, no miss alloc.
    let f = ic.borrow_mut().access_lookup(ICacheCheckAccessReq {
        valid: true,
        check_only: true,
        set: 3,
        paddr_line: 0x8000_1000,
        window_half: 0,
        fault: true,
    });
    assert_eq!(f.ext.status, ICacheCheckStatus::Fault);
    assert!(!f.read_data_array && !f.alloc_miss);

    // Install two VIPT aliases of the same physical line 0x8000_1000 in sets 3 and 19,
    // plus an unrelated page in set 4.
    ic.borrow_mut().install_line(ICacheMetaInstallReq { set: 3, way: 1, paddr_line: 0x8000_1000 });
    sim.tick();
    ic.borrow_mut().install_line(ICacheMetaInstallReq { set: 19, way: 0, paddr_line: 0x8000_1000 });
    sim.tick();
    ic.borrow_mut().install_line(ICacheMetaInstallReq { set: 4, way: 0, paddr_line: 0x8000_9000 });
    sim.tick();

    // Check-only hit: returns line_ref & mask, NO data read, NO miss alloc.
    let h = ic.borrow_mut().access_lookup(ICacheCheckAccessReq {
        valid: true,
        check_only: true,
        set: 3,
        paddr_line: 0x8000_1000,
        window_half: 0,
        fault: false,
    });
    assert_eq!(h.ext.status, ICacheCheckStatus::CheckHit);
    assert!(!h.read_data_array && !h.alloc_miss && h.ext.line_ref.valid);
    let lref = h.ext.line_ref;

    // Concurrent mask sets merge by OR (granule 1 -> bit 1, granule 2 -> bit 2, granule 5 -> 01^01=0 -> bit 0).
    assert!(ic.borrow_mut().set_trace_mask(ICacheMaskSetReq {
        valid: true,
        line_ref: lref,
        window_half: 0,
        granule: 1,
    }).accepted);
    assert!(ic.borrow_mut().set_trace_mask(ICacheMaskSetReq {
        valid: true,
        line_ref: lref,
        window_half: 0,
        granule: 2,
    }).accepted);
    sim.tick();

    let h2 = ic.borrow_mut().access_lookup(ICacheCheckAccessReq {
        valid: true,
        check_only: true,
        set: 3,
        paddr_line: 0x8000_1000,
        window_half: 0,
        fault: false,
    });
    assert_eq!(h2.ext.trace_mask, (1 << 1) | (1 << 2));

    // Hold the hit response, then send physical invalidation for 0x8000_1000:
    // - revokes BOTH aliases (set 3 and set 19), leaves unrelated set 4 intact
    // - keeps held response stable while marking held_ref_usable = false
    // - returns IcInvAck with matching snoop_id
    ic.borrow_mut().hold_hit_response(lref, 0x8000_1000);
    sim.tick();
    assert!(ic.borrow().held_valid && ic.borrow().held_ref_usable);

    ic.borrow_mut().ic_inv_req(IcInvReq { space: 0, line_addr: 0x8000_1000, snoop_id: 42 });
    sim.tick();
    assert!(!ic.borrow().lines[3][1].valid);
    assert!(!ic.borrow().lines[19][0].valid);
    assert!(ic.borrow().lines[4][0].valid, "unrelated page must stay valid");
    assert!(ic.borrow().held_valid, "held response stays stable");
    assert!(!ic.borrow().held_ref_usable, "held reference marked unusable");
    assert_eq!(ic.borrow().last_inv_ack.unwrap().snoop_id, 42);

    // Stale line_ref mask set is rejected.
    assert!(!ic.borrow_mut().set_trace_mask(ICacheMaskSetReq {
        valid: true,
        line_ref: lref,
        window_half: 0,
        granule: 3,
    }).accepted);
}

#[test]
fn generation_wrap_signals_directory_invalidation_and_same_edge_inv_blocks_install() {
    let mut sim = Sim::new();
    let ic = sim.add(ICacheTraceMetaCL::<8, 2>::construct());
    sim.elaborate().unwrap();

    // Concurrent install + ic_inv_req for the same physical line: invalidation wins!
    ic.borrow_mut().install_line(ICacheMetaInstallReq { set: 0, way: 0, paddr_line: 0x9000 });
    ic.borrow_mut().ic_inv_req(IcInvReq { space: 0, line_addr: 0x9000, snoop_id: 7 });
    sim.tick();
    assert!(!ic.borrow().lines[0][0].valid);
    assert_eq!(ic.borrow().last_inv_ack.unwrap().snoop_id, 7);

    // Wrap 8-bit generation (starts at 1; 255 installs wraps 255 -> 1).
    let mut saw_wrap = false;
    for i in 0u64..260 {
        ic.borrow_mut().install_line(ICacheMetaInstallReq {
            set: 1,
            way: 0,
            paddr_line: 0x10000 + (i << 6),
        });
        sim.tick();
        if ic.borrow().dir_invalidate_on_wrap {
            saw_wrap = true;
            break;
        }
    }
    assert!(saw_wrap, "8-bit line generation wrap must raise dir_invalidate_on_wrap");
    assert_eq!(ic.borrow().perf_gen_wraps.get(), 1);
}
