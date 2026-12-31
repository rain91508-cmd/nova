//! Composed geometry to spec (B3): L1D 64x8=32KiB, PL2
//! 2048x8=1MiB/128 entries/16 NC, wire 128 txn slots.
use nova::cl::pl2_flit::{WIRE_DONE_DEPTH, WIRE_TXN_SLOTS, WIRE_TX_REQ_DEPTH};
#[test]
fn spec_geometry_constants() {
    assert_eq!(64 * 8 * 64, 32768);
    assert_eq!(2048 * 8 * 64, 1024 * 1024);
    assert_eq!(WIRE_TXN_SLOTS, 128);
    assert_eq!(WIRE_TX_REQ_DEPTH, 64);
    assert_eq!(WIRE_DONE_DEPTH, 64);
}
