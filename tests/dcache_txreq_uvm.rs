//! UVM-style verification of TXREQ issuance and RXRSP/RXDAT
//! transaction intake (PL2 spec 5.1-5.2): CleanUnique
//! permission grant from the shared-state seam, allocating
//! read/write forms, DBID data phase, RetryAck/PCrd pairing,
//! per-channel link credits, exactly-once completion and
//! refusal/backpressure handling.
//!
//! Adapter scenarios drive `ChiSnoopWire` as the peer home
//! would (flit words in, flit words out, credit pulses
//! counted); the composed scenario drives a real store held
//! behind a Shared resident through `SnoopPortCL` onto TXREQ
//! and back through an RXRSP Comp grant. Expected opcode and
//! Resp values are CHI-E.b literals, never recomputed through
//! the encoder under test. Resp codes: I=0b000, SC=0b001,
//! UC=0b010, SD=0b011, SC+PassDirty=0b101, UD=0b110.

use nova::cl::bac_v2::BACV2;
use nova::cl::o3_cpu::{O3Cpu, SnoopPortCL};
use nova::cl::params::{DCACHE_READ_PORTS, L2_HIT_LAT};
use nova::cl::pl2_cache::PL2CacheCL;
use nova::cl::pl2_chi::{ChiReqOp, CohState, SnoopOp, TxChannel};
use nova::cl::pl2_flit::*;
use nova::cl::types::{CacheLineBytes, PL2MemReq, PL2MemResp, CACHE_LINE_ZERO, PL2_MEM_RESP_EMPTY};
use nova::tb::chi_home::{bind_chi_home, ChiHomeMemCL};
use ratchet::{bind, cl_component, cl_impl, Caller, Pending, PendingBatch, Sim};
use std::collections::BTreeSet;

const LOCAL: u16 = 3;
const HOME: u16 = 64;
const SN: u16 = 65;
const FWD: u16 = 9;

fn up(cap: u8) -> ChiSnoopWire {
    let mut w = ChiSnoopWire::new(LOCAL, HOME, cap);
    w.activate().unwrap();
    w
}

fn txn(op: ChiReqOp, addr: u64) -> WireTxnReq {
    WireTxnReq {
        op,
        line_addr: addr,
        data: [0; 64],
        exp_comp_ack: false,
        qos: 0,
        upgrade_id: 0,
        owner_id: 0,
        owner_valid: false,
        size: 64,
        order: 0,
        mem_attr: 0,
        excl: false,
        tgt_node: 0,
        tgt_valid: false,
    }
}

/// Issue and send one request; returns (txn_id, decoded flit).
fn issue_pop(w: &mut ChiSnoopWire, req: WireTxnReq) -> (u16, ReqFlit) {
    let id = w.issue_txn(req).expect("issue accepted");
    let flit = ReqFlit::decode(w.pop_tx_req().expect("TXREQ flit sent")).unwrap();
    assert_eq!(flit.txn_id, id);
    assert_eq!((flit.tgt_node, flit.src_node), (HOME, LOCAL));
    (id, flit)
}

fn rsp(op: ChiRspOp, txn_id: u16, resp: u8, dbid: u16) -> u64 {
    rsp_from(HOME, op, txn_id, resp, dbid, 0)
}

fn rsp_from(src: u16, op: ChiRspOp, txn_id: u16, resp: u8, dbid: u16, pcrd_type: u8) -> u64 {
    RspFlit {
        qos: 0,
        tgt_node: LOCAL,
        src_node: src,
        txn_id,
        op,
        resp,
        resp_err: RespErr::Ok,
        dbid,
        pcrd_type,
    }
    .encode()
    .unwrap()
}

fn dat(op: ChiDatOp, txn_id: u16, resp: u8, data_id: u8, byte: u8, dbid: u16) -> [u64; 6] {
    dat_from(HOME, op, txn_id, resp, data_id, byte, dbid)
}

fn dat_from(
    src: u16,
    op: ChiDatOp,
    txn_id: u16,
    resp: u8,
    data_id: u8,
    byte: u8,
    dbid: u16,
) -> [u64; 6] {
    let word = u64::from_le_bytes([byte; 8]);
    DatFlit {
        qos: 0,
        tgt_node: LOCAL,
        src_node: src,
        txn_id,
        op,
        resp,
        resp_err: RespErr::Ok,
        dbid,
        data_id,
        be: u32::MAX,
        data: [word; 4],
    }
    .encode()
    .unwrap()
}

struct Cov(BTreeSet<&'static str>);
impl Cov {
    fn hit(&mut self, bin: &'static str) {
        self.0.insert(bin);
    }
    fn close(&self, bins: &[&'static str]) {
        for b in bins {
            assert!(self.0.contains(b), "coverage bin unhit: {b}");
        }
    }
}

#[test]
fn txreq_clean_unique_grant_credits_and_link_gate() {
    let mut cov = Cov(BTreeSet::new());
    let mut w = ChiSnoopWire::new(LOCAL, HOME, 2);

    // Down link: issue refused as backpressure, no identity
    // or slot consumed, no protocol error counted.
    assert_eq!(
        w.issue_txn(txn(ChiReqOp::CleanUnique, 0x2000)),
        Err(WireError::LinkDown)
    );
    assert_eq!(w.live_txns(), 0);
    assert_eq!(w.proto_errors, 0);
    cov.hit("issue_link_down");

    w.activate().unwrap();
    let (id, flit) = issue_pop(&mut w, txn(ChiReqOp::CleanUnique, 0x2000));
    assert_eq!(flit.opcode, 0x0B, "CleanUnique opcode");
    assert_eq!(flit.addr, 0x2000);
    assert_eq!(flit.size, 6, "64-byte line");
    assert!(flit.allow_retry);
    assert!(!flit.exp_comp_ack);
    assert_eq!(flit.mem_attr, 0b11010, "Cacheable|EWA|SnpAttr");
    assert_eq!(w.tx_credit(TxChannel::Req), 1, "one TXREQ credit consumed");
    assert!(w.pop_tx_req().is_none());
    cov.hit("clean_unique_issue");

    // A second live transaction for the same line is refused
    // (CHI hazard serialization); the caller holds it.
    assert_eq!(
        w.issue_txn(txn(ChiReqOp::CleanUnique, 0x2000)),
        Err(WireError::DuplicateTxn)
    );
    cov.hit("duplicate_line_refused");

    // Downgraded grant: Comp returns SharedClean, delivered
    // exactly once; the consumer re-requests.
    w.rx_rsp(rsp(ChiRspOp::Comp, id, 0b001, 0)).unwrap();
    assert_eq!(
        w.rx_rsp(rsp(ChiRspOp::Comp, id, 0b001, 0)),
        Err(WireError::DuplicateResp),
        "duplicate Comp while completion queued"
    );
    let done = w.pop_completion().expect("completion");
    assert_eq!(done.txn_id, id);
    assert_eq!(done.op, ChiReqOp::CleanUnique);
    assert_eq!(done.state, CohState::SharedClean);
    assert!(!done.data_valid);
    assert!(w.pop_completion().is_none(), "exactly once");
    assert_eq!(
        w.rx_rsp(rsp(ChiRspOp::Comp, id, 0b001, 0)),
        Err(WireError::UnknownTxn),
        "late duplicate has no live owner"
    );
    assert_eq!(w.live_txns(), 0);
    cov.hit("downgraded_grant_exactly_once");

    // Re-request after the downgraded grant: UniqueClean.
    // The seam identity rides the slot and completion so
    // the port can echo it in exactly one grant.
    let mut re_req = txn(ChiReqOp::CleanUnique, 0x2000);
    re_req.upgrade_id = 0x1234;
    let (id2, _) = issue_pop(&mut w, re_req);
    assert_ne!(id2, id, "TxnID cycles, never aliases live");
    assert_eq!(w.tx_credit(TxChannel::Req), 0);
    w.rx_rsp(rsp(ChiRspOp::Comp, id2, 0b010, 0)).unwrap();
    let done = w.pop_completion().unwrap();
    assert_eq!(done.state, CohState::UniqueClean);
    assert_eq!(done.upgrade_id, 0x1234, "identity echoed");
    cov.hit("unique_grant");

    // RXRSP arrivals consumed and returned one credit each:
    // four arrivals (2 Comp, duplicate, late) owe four pulses
    // and the granted pool is whole again.
    assert_eq!(w.rx_rsp_credit(), 2);
    assert_eq!(w.take_rx_rsp_credit_returns(), 4);
    assert_eq!(w.take_rx_rsp_credit_returns(), 0);
    cov.hit("rx_rsp_credit_return");

    // TXREQ credit exhaustion holds the flit queued; an LCRDV
    // pulse releases exactly one and surplus clamps at cap.
    let _id3 = w.issue_txn(txn(ChiReqOp::CleanUnique, 0x3000)).unwrap();
    assert!(w.pop_tx_req().is_none(), "held, not dropped");
    assert_eq!(w.tx_req_pending(), 1);
    w.grant_tx_req_credit(1);
    assert!(w.pop_tx_req().is_some());
    w.grant_tx_req_credit(9);
    assert_eq!(w.tx_credit(TxChannel::Req), 2, "clamped at cap");
    cov.hit("tx_req_credit_stall");

    // Deactivation with a live transaction enters
    // Deactivating and drains to Down; traffic on the down
    // link is refused counted.
    w.deactivate().unwrap();
    assert_eq!(w.link_state(), LinkState::Deactivating);
    assert_eq!(w.deactivate(), Err(WireError::LinkBusy));
    w.rx_rsp(rsp(ChiRspOp::Comp, _id3, 0b110, 0)).unwrap();
    let done = w.pop_completion().unwrap();
    assert_eq!(done.state, CohState::UniqueDirty);
    assert!(done.dirty_transfer);
    assert_eq!(w.take_rx_rsp_credit_returns(), 1);
    assert_eq!(w.link_state(), LinkState::Down);
    w.deactivate().unwrap();
    let errors = w.proto_errors;
    assert_eq!(
        w.rx_rsp(rsp(ChiRspOp::Comp, _id3, 0b010, 0)),
        Err(WireError::LinkDown)
    );
    assert_eq!(w.proto_errors, errors + 1);
    cov.hit("deactivate_gate");

    cov.close(&[
        "issue_link_down",
        "clean_unique_issue",
        "duplicate_line_refused",
        "downgraded_grant_exactly_once",
        "unique_grant",
        "rx_rsp_credit_return",
        "tx_req_credit_stall",
        "deactivate_gate",
    ]);
}

#[test]
fn txreq_read_allocate_compdata_fill() {
    let mut cov = Cov(BTreeSet::new());
    let mut w = up(8);

    // ReadClean with ExpCompAck: receipt is ordering only,
    // CompData beats assemble out of order, duplicate beat
    // refused, CompAck follows completion naming the DBID.
    let mut req = txn(ChiReqOp::ReadClean, 0x3000);
    req.exp_comp_ack = true;
    let (id, flit) = issue_pop(&mut w, req);
    assert_eq!(flit.opcode, 0x02, "ReadClean opcode");
    assert_eq!(flit.mem_attr, 0b11011, "Allocate|Cacheable|EWA|SnpAttr");
    assert!(flit.exp_comp_ack);
    w.rx_rsp(rsp(ChiRspOp::ReadReceipt, id, 0, 0)).unwrap();
    assert!(w.pop_completion().is_none(), "receipt does not complete");
    assert_eq!(
        w.rx_rsp(rsp(ChiRspOp::ReadReceipt, id, 0, 0)),
        Err(WireError::DuplicateResp)
    );
    cov.hit("read_receipt");

    w.rx_dat(dat(ChiDatOp::CompData, id, 0b001, 0b10, 0xB1, 0x123))
        .unwrap();
    assert!(w.pop_completion().is_none(), "one beat is not a fill");
    assert_eq!(
        w.rx_dat(dat(ChiDatOp::CompData, id, 0b001, 0b10, 0xB1, 0x123)),
        Err(WireError::DuplicateBeat)
    );
    w.rx_dat(dat(ChiDatOp::CompData, id, 0b001, 0b00, 0xA0, 0x123))
        .unwrap();
    let done = w.pop_completion().expect("fill completion");
    assert_eq!(done.state, CohState::SharedClean);
    assert!(done.data_valid);
    assert!(done.read_receipt);
    assert_eq!(&done.line_data[0..32], &[0xA0; 32]);
    assert_eq!(&done.line_data[32..64], &[0xB1; 32]);
    assert!(w.pop_completion().is_none());
    cov.hit("compdata_fill_out_of_order");

    let ack = RspFlit::decode(w.pop_tx_rsp().expect("CompAck queued")).unwrap();
    assert_eq!(ack.op, ChiRspOp::CompAck);
    assert_eq!(ack.op.opcode(), 0x2);
    assert_eq!(
        (ack.tgt_node, ack.src_node, ack.txn_id),
        (HOME, LOCAL, 0x123)
    );
    assert!(w.pop_tx_rsp().is_none(), "CompAck exactly once");
    assert_eq!(w.live_txns(), 0);
    cov.hit("comp_ack");

    // ReadUnique with separate response/data obligations.
    let (id, flit) = issue_pop(&mut w, txn(ChiReqOp::ReadUnique, 0x3040));
    assert_eq!(flit.opcode, 0x07, "ReadUnique opcode");
    w.rx_rsp(rsp(ChiRspOp::RespSepData, id, 0b110, 7)).unwrap();
    assert!(w.pop_completion().is_none(), "data still owed");
    w.rx_dat(dat(ChiDatOp::DataSepResp, id, 0b110, 0b00, 0x11, 7))
        .unwrap();
    assert!(w.pop_completion().is_none());
    w.rx_dat(dat(ChiDatOp::DataSepResp, id, 0b110, 0b10, 0x22, 7))
        .unwrap();
    let done = w.pop_completion().unwrap();
    assert_eq!(done.state, CohState::UniqueDirty);
    assert!(done.dirty_transfer);
    assert_eq!(done.line_data[0], 0x11);
    assert_eq!(done.line_data[63], 0x22);
    cov.hit("resp_sep_data");

    // Forwarded fill data owes the home completion.
    let (id, _) = issue_pop(&mut w, txn(ChiReqOp::ReadClean, 0x3080));
    w.rx_dat(dat_from(
        FWD,
        ChiDatOp::SnpRespDataFwded,
        id,
        0b010,
        0b00,
        0x33,
        0,
    ))
    .unwrap();
    w.rx_dat(dat_from(
        FWD,
        ChiDatOp::SnpRespDataFwded,
        id,
        0b010,
        0b10,
        0x44,
        0,
    ))
    .unwrap();
    assert!(w.pop_completion().is_none(), "home Comp still owed");
    w.rx_rsp(rsp(ChiRspOp::Comp, id, 0b010, 9)).unwrap();
    let done = w.pop_completion().unwrap();
    assert_eq!(done.state, CohState::UniqueClean);
    assert_eq!(done.line_data[0], 0x33);
    assert_eq!(done.line_data[63], 0x44);
    cov.hit("forwarded_fill");

    // State-inconsistent beat refused with the transaction
    // retained; the consistent beat completes the fill.
    let (id, _) = issue_pop(&mut w, txn(ChiReqOp::ReadClean, 0x30c0));
    w.rx_dat(dat(ChiDatOp::CompData, id, 0b001, 0b00, 0x55, 3))
        .unwrap();
    assert_eq!(
        w.rx_dat(dat(ChiDatOp::CompData, id, 0b010, 0b10, 0x66, 3)),
        Err(WireError::ProtocolError)
    );
    w.rx_dat(dat(ChiDatOp::CompData, id, 0b001, 0b10, 0x66, 3))
        .unwrap();
    let done = w.pop_completion().unwrap();
    assert_eq!(done.state, CohState::SharedClean);
    assert_eq!(done.line_data[63], 0x66);
    cov.hit("state_inconsistent_beat");

    // RXDAT credit returns mirror RXRSP.
    assert_eq!(w.rx_dat_credit(), 8);
    assert!(w.take_rx_dat_credit_returns() > 0);
    cov.hit("rx_dat_credit_return");

    cov.close(&[
        "read_receipt",
        "compdata_fill_out_of_order",
        "comp_ack",
        "resp_sep_data",
        "forwarded_fill",
        "state_inconsistent_beat",
        "rx_dat_credit_return",
    ]);
}

#[test]
fn txreq_write_allocate_dbid_data_phase() {
    let mut cov = Cov(BTreeSet::new());
    let mut w = up(8);

    // WriteBackFull: plain Comp before DBID is a protocol
    // error; DBIDResp from the subordinate enables the data
    // phase to that node under the DBID; Comp completes.
    let mut req = txn(ChiReqOp::WriteBackFull, 0x4000);
    req.data = [0x5A; 64];
    let (id, flit) = issue_pop(&mut w, req);
    assert_eq!(flit.opcode, 0x1B, "WriteBackFull opcode");
    assert_eq!(
        w.rx_rsp(rsp(ChiRspOp::Comp, id, 0b000, 0)),
        Err(WireError::ProtocolError)
    );
    w.rx_rsp(rsp_from(SN, ChiRspOp::DBIDResp, id, 0, 0x77, 0))
        .unwrap();
    assert_eq!(
        w.rx_rsp(rsp_from(SN, ChiRspOp::DBIDResp, id, 0, 0x77, 0)),
        Err(WireError::DuplicateResp)
    );
    assert!(w.pop_completion().is_none(), "completion still owed");
    let b0 = DatFlit::decode(w.pop_tx_dat().expect("copyback beat0")).unwrap();
    assert_eq!(b0.op, ChiDatOp::CopyBackWrData);
    assert_eq!(b0.op.opcode(), 0x2);
    assert_eq!((b0.tgt_node, b0.src_node, b0.txn_id), (SN, LOCAL, 0x77));
    assert_eq!(b0.resp, 0b100, "I + PassDirty");
    assert_eq!(b0.data_id, 0b00);
    assert_eq!(b0.be, u32::MAX);
    assert_eq!(b0.data, [0x5A5A_5A5A_5A5A_5A5A; 4]);
    let b1 = DatFlit::decode(w.pop_tx_dat().expect("copyback beat1")).unwrap();
    assert_eq!(b1.data_id, 0b10);
    assert!(w.pop_tx_dat().is_none());
    w.rx_rsp(rsp(ChiRspOp::Comp, id, 0b000, 0x77)).unwrap();
    let done = w.pop_completion().unwrap();
    assert_eq!(done.state, CohState::Invalid);
    assert!(!done.data_valid);
    assert!(done.dbid_valid);
    assert_eq!(done.dbid, 0x77);
    cov.hit("writeback_dbid");

    // WriteCleanFull with CompDBIDResp: early completion
    // cannot release the unsent payload; beats queue with
    // the retained UniqueClean Resp and the completion
    // delivers once storage is secured.
    let mut req = txn(ChiReqOp::WriteCleanFull, 0x4040);
    req.data = [0x6B; 64];
    let (id, flit) = issue_pop(&mut w, req);
    assert_eq!(flit.opcode, 0x17, "WriteCleanFull opcode");
    w.rx_rsp(rsp_from(SN, ChiRspOp::CompDBIDResp, id, 0b010, 0x88, 0))
        .unwrap();
    let done = w.pop_completion().expect("combined completion");
    assert_eq!(done.state, CohState::UniqueClean);
    assert_eq!(done.dbid, 0x88);
    let b0 = DatFlit::decode(w.pop_tx_dat().expect("retained payload beat0")).unwrap();
    assert_eq!((b0.tgt_node, b0.txn_id, b0.resp), (SN, 0x88, 0b010));
    assert_eq!(b0.data, [0x6B6B_6B6B_6B6B_6B6B; 4]);
    let _ = w.pop_tx_dat().unwrap();
    assert_eq!(w.live_txns(), 0);
    cov.hit("comp_dbid_resp");

    // DBIDRespOrd enables the same data phase (ordered
    // stream form); a DBID for a non-write is refused.
    let mut req = txn(ChiReqOp::WriteBackFull, 0x4080);
    req.data = [0x7C; 64];
    let (id, _) = issue_pop(&mut w, req);
    w.rx_rsp(rsp_from(SN, ChiRspOp::DBIDRespOrd, id, 0, 0x99, 0))
        .unwrap();
    let b0 = DatFlit::decode(w.pop_tx_dat().unwrap()).unwrap();
    assert_eq!(b0.txn_id, 0x99);
    let _ = w.pop_tx_dat().unwrap();
    w.rx_rsp(rsp(ChiRspOp::Comp, id, 0b000, 0x99)).unwrap();
    let _ = w.pop_completion().unwrap();
    cov.hit("dbid_resp_ord");

    let (id, _) = issue_pop(&mut w, txn(ChiReqOp::CleanUnique, 0x40c0));
    assert_eq!(
        w.rx_rsp(rsp_from(SN, ChiRspOp::DBIDResp, id, 0, 1, 0)),
        Err(WireError::ProtocolError)
    );
    w.rx_rsp(rsp(ChiRspOp::Comp, id, 0b010, 0)).unwrap();
    let _ = w.pop_completion().unwrap();
    cov.hit("dbid_non_write_refused");

    cov.close(&[
        "writeback_dbid",
        "comp_dbid_resp",
        "dbid_resp_ord",
        "dbid_non_write_refused",
    ]);
}

#[test]
fn txreq_retry_pcrd_pairing() {
    let mut cov = Cov(BTreeSet::new());
    let mut w = up(8);

    // RetryAck then PCrdGrant: type must match, retry issues
    // once with AllowRetry=0 and the granted type; a second
    // retry cycle is refused.
    let (id, _) = issue_pop(&mut w, txn(ChiReqOp::CleanUnique, 0x5000));
    w.rx_rsp(rsp_from(HOME, ChiRspOp::RetryAck, id, 0, 0, 3))
        .unwrap();
    assert!(w.pop_tx_req().is_none(), "no credit, no retry");
    assert_eq!(
        w.rx_rsp(rsp(ChiRspOp::Comp, id, 0b010, 0)),
        Err(WireError::ProtocolError),
        "original request was not accepted"
    );
    assert_eq!(
        w.rx_rsp(rsp_from(HOME, ChiRspOp::PCrdGrant, id, 0, 0, 4)),
        Err(WireError::ProtocolError),
        "credit type mismatch"
    );
    w.rx_rsp(rsp_from(HOME, ChiRspOp::PCrdGrant, id, 0, 0, 3))
        .unwrap();
    let retry = ReqFlit::decode(w.pop_tx_req().expect("retry flit")).unwrap();
    assert_eq!(retry.opcode, 0x0B);
    assert_eq!(retry.txn_id, id);
    assert!(!retry.allow_retry);
    assert_eq!(retry.pcrd_type, 3);
    assert_eq!(w.retries_queued, 1);
    assert_eq!(
        w.rx_rsp(rsp_from(HOME, ChiRspOp::RetryAck, id, 0, 0, 3)),
        Err(WireError::DuplicateResp)
    );
    w.rx_rsp(rsp(ChiRspOp::Comp, id, 0b010, 0)).unwrap();
    let done = w.pop_completion().unwrap();
    assert_eq!(done.state, CohState::UniqueClean);
    cov.hit("retry_ack_then_grant");

    // PCrdGrant precedes RetryAck: recorded, consumed once
    // on the matching retry.
    let (id, _) = issue_pop(&mut w, txn(ChiReqOp::ReadClean, 0x5040));
    w.rx_rsp(rsp_from(HOME, ChiRspOp::PCrdGrant, id, 0, 0, 1))
        .unwrap();
    assert!(w.pop_tx_req().is_none(), "grant alone does not retry");
    assert_eq!(
        w.rx_rsp(rsp_from(HOME, ChiRspOp::PCrdGrant, id, 0, 0, 1)),
        Err(WireError::DuplicateResp)
    );
    w.rx_rsp(rsp_from(HOME, ChiRspOp::RetryAck, id, 0, 0, 1))
        .unwrap();
    let retry = ReqFlit::decode(w.pop_tx_req().expect("retry flit")).unwrap();
    assert_eq!(retry.opcode, 0x02);
    assert!(!retry.allow_retry);
    assert_eq!(retry.pcrd_type, 1);
    w.rx_dat(dat(ChiDatOp::CompData, id, 0b001, 0b00, 0x11, 5))
        .unwrap();
    w.rx_dat(dat(ChiDatOp::CompData, id, 0b001, 0b10, 0x22, 5))
        .unwrap();
    let done = w.pop_completion().unwrap();
    assert_eq!(done.state, CohState::SharedClean);
    cov.hit("grant_then_retry_ack");

    // Grant races completion: the unused credit returns on
    // TXREQ as PCrdReturn and the slot frees.
    let (id, _) = issue_pop(&mut w, txn(ChiReqOp::CleanUnique, 0x5080));
    w.rx_rsp(rsp_from(HOME, ChiRspOp::PCrdGrant, id, 0, 0, 2))
        .unwrap();
    w.rx_rsp(rsp(ChiRspOp::Comp, id, 0b010, 0)).unwrap();
    let ret = ReqFlit::decode(w.pop_tx_req().expect("PCrdReturn flit")).unwrap();
    assert_eq!(ret.opcode, 0x05, "PCrdReturn opcode");
    assert_eq!(ret.txn_id, id);
    assert_eq!(ret.pcrd_type, 2);
    assert_eq!(w.pcrd_returns_queued, 1);
    let done = w.pop_completion().unwrap();
    assert_eq!(done.state, CohState::UniqueClean);
    assert_eq!(w.live_txns(), 0);
    cov.hit("pcrd_return_on_completion");

    cov.close(&[
        "retry_ack_then_grant",
        "grant_then_retry_ack",
        "pcrd_return_on_completion",
    ]);
}

#[test]
fn txreq_refusals_and_table_backpressure() {
    let mut cov = Cov(BTreeSet::new());
    let mut w = up(8);

    // PCrdReturn is not an issueable demand form, and
    // malformed addresses refuse at issue with no slot or
    // identity consumed. (Exact NoSnp forms issue since the
    // demand-wire landing; see dcache_demand_wire_uvm.)
    assert_eq!(
        w.issue_txn(txn(ChiReqOp::PCrdReturn, 0x6000)),
        Err(WireError::UnsupportedOp)
    );
    assert_eq!(
        w.issue_txn(txn(ChiReqOp::ReadClean, 0x6008)),
        Err(WireError::BadFlit),
        "unaligned line"
    );
    assert_eq!(
        w.issue_txn(txn(ChiReqOp::ReadClean, 1u64 << 50)),
        Err(WireError::BadFlit),
        "address wider than the profile"
    );
    assert_eq!(w.live_txns(), 0);
    cov.hit("issue_refusals");

    // Unknown identity, wrong target/source and unexpected
    // channel forms are counted refusals.
    assert_eq!(
        w.rx_rsp(rsp(ChiRspOp::Comp, 999, 0b010, 0)),
        Err(WireError::UnknownTxn)
    );
    assert_eq!(
        w.rx_dat(dat(ChiDatOp::CompData, 999, 0b001, 0b00, 0x11, 0)),
        Err(WireError::UnknownTxn)
    );
    let mut wrong_tgt = RspFlit::decode(rsp(ChiRspOp::Comp, 1, 0b010, 0)).unwrap();
    wrong_tgt.tgt_node = 9;
    assert_eq!(
        w.rx_rsp(wrong_tgt.encode().unwrap()),
        Err(WireError::WrongTarget)
    );
    assert_eq!(
        w.rx_rsp(rsp(ChiRspOp::SnpResp, 1, 0b000, 0)),
        Err(WireError::UnexpectedRxRsp)
    );
    assert_eq!(
        w.rx_dat(dat(ChiDatOp::CopyBackWrData, 1, 0b100, 0b00, 0x11, 0)),
        Err(WireError::UnexpectedRxDat)
    );
    cov.hit("intake_refusals");

    // Response before the request flit is sent cannot come
    // from the peer; wrong-source Comp likewise. The live
    // transaction is retained through both refusals.
    let id = w.issue_txn(txn(ChiReqOp::CleanUnique, 0x6040)).unwrap();
    assert_eq!(
        w.rx_rsp(rsp(ChiRspOp::Comp, id, 0b010, 0)),
        Err(WireError::ProtocolError)
    );
    let _ = w.pop_tx_req().unwrap();
    assert_eq!(
        w.rx_rsp(rsp_from(FWD, ChiRspOp::Comp, id, 0b010, 0, 0)),
        Err(WireError::WrongSource)
    );
    w.rx_rsp(rsp(ChiRspOp::Comp, id, 0b010, 0)).unwrap();
    let _ = w.pop_completion().unwrap();
    cov.hit("early_and_wrong_source");

    // Bad DataID for the F=32 profile refused, fill retained.
    let (id, _) = issue_pop(&mut w, txn(ChiReqOp::ReadClean, 0x6080));
    assert_eq!(
        w.rx_dat(dat(ChiDatOp::CompData, id, 0b001, 0b01, 0x11, 0)),
        Err(WireError::BadFlit)
    );
    w.rx_dat(dat(ChiDatOp::CompData, id, 0b001, 0b00, 0x11, 0))
        .unwrap();
    w.rx_dat(dat(ChiDatOp::CompData, id, 0b001, 0b10, 0x22, 0))
        .unwrap();
    let _ = w.pop_completion().unwrap();
    cov.hit("bad_data_id");

    // Transaction table full is backpressure: sixteen live
    // identities distinct, the seventeenth holds at the
    // caller and issues once a completion pops.
    let mut ids = Vec::new();
    for i in 0..16u64 {
        ids.push(
            w.issue_txn(txn(ChiReqOp::CleanUnique, 0x8000 + i * 64))
                .unwrap(),
        );
    }
    let mut uniq = ids.clone();
    uniq.sort_unstable();
    uniq.dedup();
    assert_eq!(uniq.len(), 16, "live TxnIDs distinct");
    assert_eq!(
        w.issue_txn(txn(ChiReqOp::CleanUnique, 0x9000)),
        Err(WireError::NoTxnSlot)
    );
    cov.hit("txn_table_full");
    // Send all sixteen (refill to cap 8 credits first, one
    // LCRDV refill midway).
    w.grant_tx_req_credit(8);
    for _ in 0..8 {
        assert!(w.pop_tx_req().is_some());
    }
    assert!(w.pop_tx_req().is_none(), "TXREQ credit exhausted");
    w.grant_tx_req_credit(8);
    for _ in 0..8 {
        assert!(w.pop_tx_req().is_some());
    }
    for id in &ids {
        w.rx_rsp(rsp(ChiRspOp::Comp, *id, 0b010, 0)).unwrap();
    }
    assert_eq!(w.done_pending(), 16);
    let held = w.issue_txn(txn(ChiReqOp::CleanUnique, 0x9000));
    assert_eq!(held, Err(WireError::NoTxnSlot), "slot retained until pop");
    let _ = w.pop_completion().unwrap();
    let held_id = w.issue_txn(txn(ChiReqOp::CleanUnique, 0x9000)).unwrap();
    for _ in 0..15 {
        let _ = w.pop_completion().unwrap();
    }
    assert_eq!(w.live_txns(), 1);
    w.grant_tx_req_credit(1);
    let _ = w.pop_tx_req().unwrap();
    w.rx_rsp(rsp(ChiRspOp::Comp, held_id, 0b010, 0)).unwrap();
    let _ = w.pop_completion().unwrap();
    assert_eq!(w.live_txns(), 0);
    cov.hit("slot_recycle_after_pop");

    // Channel independence: TXREQ credit exhaustion does not
    // block a snoop response on TXRSP.
    let mut w = up(1);
    let (_a, _) = issue_pop(&mut w, txn(ChiReqOp::CleanUnique, 0xa000));
    let _b = w.issue_txn(txn(ChiReqOp::CleanUnique, 0xa040)).unwrap();
    assert!(w.pop_tx_req().is_none(), "TXREQ stalled");
    let snp = SnpFlit {
        qos: 0,
        tgt_node: LOCAL,
        src_node: HOME,
        txn_id: 42,
        opcode: SnoopOp::Query.opcode(false).unwrap(),
        addr: 0xb000,
        ret_to_src: false,
        fwd_node: 0,
        fwd_txn: 0,
        do_not_go_to_sd: false,
    }
    .encode()
    .unwrap();
    let req = w.rx_snp(snp).unwrap();
    w.on_snoop_resp(WireSnoopResp {
        snoop_id: req.snoop_id,
        data_valid: false,
        line_data: [0; 64],
        final_state: CohState::Invalid,
        dirty_transfer: false,
    })
    .unwrap();
    let r = RspFlit::decode(w.pop_tx_rsp().expect("TXRSP flows")).unwrap();
    assert_eq!(r.op, ChiRspOp::SnpResp);
    assert!(w.pop_tx_req().is_none(), "TXREQ still stalled");
    w.grant_tx_req_credit(1);
    assert!(w.pop_tx_req().is_some());
    cov.hit("channel_independence");

    cov.close(&[
        "issue_refusals",
        "intake_refusals",
        "early_and_wrong_source",
        "bad_data_id",
        "txn_table_full",
        "slot_recycle_after_pop",
        "channel_independence",
    ]);
}

#[test]
fn txreq_tx_storage_backpressure_pumps() {
    let mut cov = Cov(BTreeSet::new());
    let mut w = up(8);

    // Fill TXRSP storage (16) with snoop responses; a
    // ReadClean CompAck then waits for storage while its
    // completion still delivers, and the slot is retained
    // until the CompAck queues.
    for i in 0..16u16 {
        let snp = SnpFlit {
            qos: 0,
            tgt_node: LOCAL,
            src_node: HOME,
            txn_id: i,
            opcode: SnoopOp::Query.opcode(false).unwrap(),
            addr: 0xc000 + (i as u64) * 64,
            ret_to_src: false,
            fwd_node: 0,
            fwd_txn: 0,
            do_not_go_to_sd: false,
        }
        .encode()
        .unwrap();
        let req = w.rx_snp(snp).unwrap();
        w.on_snoop_resp(WireSnoopResp {
            snoop_id: req.snoop_id,
            data_valid: false,
            line_data: [0; 64],
            final_state: CohState::Invalid,
            dirty_transfer: false,
        })
        .unwrap();
        let _ = w.take_rx_snp_credit_returns();
    }
    assert_eq!(w.tx_rsp_pending(), WIRE_TX_RSP_DEPTH);
    let mut req = txn(ChiReqOp::ReadClean, 0xd000);
    req.exp_comp_ack = true;
    let (id, _) = issue_pop(&mut w, req);
    w.rx_dat(dat(ChiDatOp::CompData, id, 0b001, 0b00, 0x11, 0x42))
        .unwrap();
    w.rx_dat(dat(ChiDatOp::CompData, id, 0b001, 0b10, 0x22, 0x42))
        .unwrap();
    let done = w
        .pop_completion()
        .expect("completion not held by CompAck storage");
    assert_eq!(done.state, CohState::SharedClean);
    assert_eq!(w.live_txns(), 1, "slot retained for CompAck");
    assert_eq!(w.comp_acks_queued, 0);
    // One TXRSP pop frees storage; the pump queues CompAck
    // at the tail and the slot frees.
    let _ = w.pop_tx_rsp().unwrap();
    assert_eq!(w.comp_acks_queued, 1);
    assert_eq!(w.live_txns(), 0);
    let mut last = None;
    while let Some(word) = w.pop_tx_rsp() {
        last = Some(RspFlit::decode(word).unwrap());
        w.rx_rsp(RspFlit::lcrd_return(HOME, LOCAL).encode().unwrap())
            .unwrap();
    }
    let ack = last.expect("CompAck at tail");
    assert_eq!(ack.op, ChiRspOp::CompAck);
    assert_eq!(ack.txn_id, 0x42);
    cov.hit("comp_ack_storage_pump");

    // Fill TXDAT storage (32 beats) with snoop data; a
    // copyback data phase then waits, its completion held
    // until the beats secure storage, then delivers.
    let mut w = up(8);
    for i in 0..16u16 {
        let snp = SnpFlit {
            qos: 0,
            tgt_node: LOCAL,
            src_node: HOME,
            txn_id: i,
            opcode: SnoopOp::Unique.opcode(false).unwrap(),
            addr: 0xe000 + (i as u64) * 64,
            ret_to_src: true,
            fwd_node: 0,
            fwd_txn: 0,
            do_not_go_to_sd: false,
        }
        .encode()
        .unwrap();
        let req = w.rx_snp(snp).unwrap();
        w.on_snoop_resp(WireSnoopResp {
            snoop_id: req.snoop_id,
            data_valid: true,
            line_data: [0x99; 64],
            final_state: CohState::Invalid,
            dirty_transfer: true,
        })
        .unwrap();
        let _ = w.take_rx_snp_credit_returns();
    }
    assert_eq!(w.tx_dat_pending(), WIRE_TX_DAT_DEPTH);
    let mut req = txn(ChiReqOp::WriteBackFull, 0xf000);
    req.data = [0x5A; 64];
    let (id, _) = issue_pop(&mut w, req);
    w.rx_rsp(rsp_from(SN, ChiRspOp::CompDBIDResp, id, 0b000, 0x77, 0))
        .unwrap();
    assert!(
        w.pop_completion().is_none(),
        "payload storage not secured, completion held"
    );
    // Drain two snoop beats; the pump queues both copyback
    // beats and the completion delivers.
    let _ = w.pop_tx_dat().unwrap();
    assert!(
        w.pop_completion().is_none(),
        "one beat of storage is not two"
    );
    let _ = w.pop_tx_dat().unwrap();
    let done = w.pop_completion().expect("completion after data storage");
    assert_eq!(done.dbid, 0x77);
    assert_eq!(w.tx_dat_pending(), WIRE_TX_DAT_DEPTH);
    cov.hit("copyback_storage_pump");

    cov.close(&["comp_ack_storage_pump", "copyback_storage_pump"]);
}

// ------------------------------------------------ composed CPU TXREQ path

const RAM_LINES: usize = 1024;
#[cl_component]
struct RamCL {
    #[state(default = [CACHE_LINE_ZERO; RAM_LINES])]
    pub mem: [CacheLineBytes; RAM_LINES],
    #[state(default = [PL2_MEM_RESP_EMPTY; 16])]
    st_resp: [PL2MemResp; 16],
    #[state(default = 0)]
    st_len: usize,
    #[pending]
    q: PendingBatch<PL2MemReq, 16>,
    #[pending]
    next_pop: Pending<usize>,
    #[caller]
    pub pl2_mem_resp: Caller<PL2MemResp, ()>,
}
impl RamCL {
    fn construct() -> Self {
        Self::cl_new()
    }
    fn write_u64(&mut self, paddr: u64, v: u64) {
        let line = ((paddr >> 6) as usize) % RAM_LINES;
        let off = (paddr & 63) as usize;
        self.mem[line][off..off + 8].copy_from_slice(&v.to_le_bytes());
    }
    fn write_word(&mut self, paddr: u64, word: u32) {
        let line = ((paddr >> 6) as usize) % RAM_LINES;
        let off = (paddr & 63) as usize;
        self.mem[line][off..off + 4].copy_from_slice(&word.to_le_bytes());
    }
}
#[cl_impl]
impl RamCL {
    #[callee]
    pub fn pl2_mem_req(&mut self, req: PL2MemReq) {
        self.q.push(req);
    }
    #[once]
    pub fn up_respond(&mut self) {
        let mut pops = 0usize;
        while pops < self.st_len {
            if self.pl2_mem_resp.rdy() {
                self.pl2_mem_resp.call(self.st_resp[pops]);
                pops = pops.wrapping_add(1);
            } else {
                break;
            }
        }
        self.next_pop.set(pops);
    }
    #[commit]
    pub fn commit(&mut self) {
        if let Some(pops) = self.next_pop.try_consume() {
            let mut j = pops;
            while j < self.st_len {
                self.st_resp[j - pops] = self.st_resp[j];
                j = j.wrapping_add(1);
            }
            self.st_len = self.st_len.wrapping_sub(pops);
        }
        for req in self.q.drain() {
            let line_idx = ((req.paddr >> 6) as usize) % RAM_LINES;
            if req.is_write {
                let off = (req.paddr & 63) as usize;
                let sz = (req.size as usize).min(64 - off);
                let mut bi = 0;
                while bi < sz {
                    self.mem[line_idx][off + bi] = req.data[bi];
                    bi = bi.wrapping_add(1);
                }
            }
            if self.st_len < 16 {
                self.st_resp[self.st_len] = PL2MemResp {
                    id: req.id,
                    data: if req.is_write {
                        CACHE_LINE_ZERO
                    } else {
                        self.mem[line_idx]
                    },
                    error: false,
                    exok: false,
                };
                self.st_len = self.st_len.wrapping_add(1);
            }
        }
    }
}

macro_rules! wire_sink {
    ($name:ident, $ty:ty, $empty:expr) => {
        #[cl_component]
        struct $name {
            #[state(default = [$empty; 64])]
            pub items: [$ty; 64],
            #[state(default = 0)]
            pub len: usize,
            #[pending]
            pub q: PendingBatch<$ty, 64>,
        }
        impl $name {
            fn construct() -> Self {
                Self::cl_new()
            }
            #[allow(dead_code)]
            fn all(&self) -> Vec<$ty> {
                let mut out = self.items[..self.len].to_vec();
                out.extend_from_slice(self.q.as_slice());
                out
            }
        }
        #[cl_impl]
        impl $name {
            #[callee]
            pub fn recv(&mut self, m: $ty) {
                self.q.push(m);
            }
            #[commit]
            pub fn commit(&mut self) {
                for m in self.q.drain() {
                    if self.len < 64 {
                        self.items[self.len] = m;
                        self.len = self.len.wrapping_add(1);
                    }
                }
            }
        }
    };
}
wire_sink!(TxReqSink, [u64; 2], [0; 2]);
wire_sink!(TxRspSink, u64, 0);
wire_sink!(TxDatSink, [u64; 6], [0; 6]);
wire_sink!(CreditSink, u8, 0);

#[test]
fn composed_cpu_clean_unique_txreq_grant_and_allocate() {
    let handle = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            type Pl2T = PL2CacheCL<32, 4, 8, 8, 4, 2, 8, DCACHE_READ_PORTS, L2_HIT_LAT, 32, 2, 4, 4, 2, 2>;
            let mut sim = Sim::new();
            sim.set_sched_seed(42);
            let cpu: O3Cpu<1, 32, 16, 16> = O3Cpu::build(&mut sim, "cpu", 1, false);
            // CHI home on the sole external wire; CleanUnique
            // grants held for the manual Comp below, demand
            // fills answered from home memory.
            let mut ram_init = ChiHomeMemCL::construct();
            ram_init.local_node = LOCAL;
            ram_init.home_node = HOME;
            ram_init.cap = 4;
            ram_init.auto_clean_unique = false;
            // 0x1000: lui x3,2; ld x4,0(x3); addi x6,x0,500;
            // loop: addi x6,x6,-1; bne x6,x0,loop;
            // addi x5,x0,77; sd x5,0(x3); jal x0,0. The delay
            // loop lets the snoop downgrade land before the
            // store reaches the Shared resident.
            ram_init.write_word(0x1000, 0x0000_21b7);
            ram_init.write_word(0x1004, 0x0001_8203);
            ram_init.write_word(0x1008, 0x1f40_0313);
            ram_init.write_word(0x100c, 0xfff3_0313);
            ram_init.write_word(0x1010, 0xfe03_1ee3);
            ram_init.write_word(0x1014, 0x04d0_0293);
            ram_init.write_word(0x1018, 0x0051_b023);
            ram_init.write_word(0x101c, 0x0000_006f);
            for i in 8..32 {
                ram_init.write_word(0x1000 + i * 4, 0x0000_0013);
            }
            ram_init.write_u64(0x2000, 42);
            // Generic-allocate fill pattern at 0x3000.
            ram_init.write_u64(0x3000, 0xA5);
            ram_init.write_u64(0x3038, 0xB5u64 << 56);
            let ram = sim.add_named("ram", ram_init);
            bind_chi_home(&cpu.snoop_port, &ram);

            macro_rules! ext {
                ($ty:ty, $callee:expr) => {{
                    let mut caller = Caller::<$ty, ()>::unbound();
                    bind(&mut caller, &cpu.snoop_port, $callee);
                    sim.declare_external(&caller);
                    caller
                }};
            }
            let snp_in = ext!([u64; 2], SnoopPortCL::rx_snp_in_ref());
            let rsp_in = {
                let mut caller = Caller::<u64, ()>::unbound();
                bind(&mut caller, &ram, ChiHomeMemCL::manual_rsp_in_ref());
                sim.declare_external(&caller);
                caller
            };
            let txn_in = ext!(WireTxnReq, SnoopPortCL::chi_txn_req_in_ref());
            let mut set_pc: Caller<(usize, u64), ()> = Caller::unbound();
            bind(&mut set_pc, &cpu.core.frontend.bac, BACV2::<1>::set_pc_ref());
            sim.declare_external(&set_pc);
            sim.elaborate().expect("elaborate composed cpu txreq");

            let tx_reqs = |ram: &ratchet::CompHandle<ChiHomeMemCL>| ram.borrow().req_flits();
            let snp_beats = |ram: &ratchet::CompHandle<ChiHomeMemCL>| {
                ram.borrow()
                    .dat_flits()
                    .into_iter()
                    .filter(|f| f.op == ChiDatOp::SnpRespData)
                    .collect::<Vec<_>>()
            };
            let copyback_beats = |ram: &ratchet::CompHandle<ChiHomeMemCL>| {
                ram.borrow()
                    .dat_flits()
                    .into_iter()
                    .filter(|f| f.op == ChiDatOp::CopyBackWrData)
                    .collect::<Vec<_>>()
            };

            let sp = set_pc.clone();
            sim.tick_with(|| sp.call((0, 0x1000)));
            for _ in 0..200 {
                sim.tick();
            }
            assert!(cpu.l1d.borrow().peek_line(0x2000).is_some(), "D copy resident");
            assert_eq!(
                cpu.pl2.borrow().peek_coh_state(0x2000),
                CohState::UniqueClean,
                "load fill installs UniqueClean"
            );

            assert!(cpu.snoop_port.borrow().state_wire.link_up());
            assert_eq!(cpu.snoop_port.borrow().state_wire.home_node(), HOME);

            // SnpShared downgrades the resident to SharedClean
            // with data returned to the home.
            let snp = SnpFlit {
                qos: 0,
                tgt_node: LOCAL,
                src_node: HOME,
                txn_id: 100,
                opcode: SnoopOp::Shared.opcode(false).unwrap(),
                addr: 0x2000,
                ret_to_src: true,
                fwd_node: 0,
                fwd_txn: 0,
                do_not_go_to_sd: false,
            }
            .encode()
            .unwrap();
            let s = snp_in.clone();
            sim.tick_with(|| s.call(snp));
            for _ in 0..300 {
                sim.tick();
                if snp_beats(&ram).len() >= 2 {
                    break;
                }
            }
            let beats = snp_beats(&ram);
            assert_eq!(beats.len(), 2, "snoop data beats");
            let b0 = beats[0];
            assert_eq!(b0.op, ChiDatOp::SnpRespData);
            assert_eq!(b0.resp, 0b001, "retained SharedClean");
            assert_eq!(b0.data[0], 42);
            assert_eq!(cpu.pl2.borrow().peek_coh_state(0x2000), CohState::SharedClean);

            // Store to the Shared resident after the delay
            // loop: held behind a CleanUnique on TXREQ,
            // exactly one request, line stays SharedClean
            // until the grant returns.
            // Demand fills (fetch + load) already crossed
            // TXREQ; the CleanUnique is the next request.
            let req_base = tx_reqs(&ram).len();
            assert!(
                tx_reqs(&ram)
                    .iter()
                    .all(|r| r.op() == Some(ChiReqOp::ReadClean)),
                "only demand ReadClean fills so far: {:?}",
                tx_reqs(&ram)
            );
            for _ in 0..20000 {
                sim.tick();
                if tx_reqs(&ram).len() > req_base {
                    break;
                }
            }
            let reqs = tx_reqs(&ram);
            assert_eq!(
                reqs.len(),
                req_base + 1,
                "one CleanUnique issued: live_txns={} tx_req_pending={} proto_errors={} wire_errors={} perm_upg={:?} pl2_state={:?} l1d={:?}",
                cpu.snoop_port.borrow().state_wire.live_txns(),
                cpu.snoop_port.borrow().state_wire.tx_req_pending(),
                cpu.snoop_port.borrow().state_wire.proto_errors,
                cpu.snoop_port.borrow().state_wire_error_count,
                cpu.pl2.borrow().state_perm_upg,
                cpu.pl2.borrow().peek_coh_state(0x2000),
                cpu.l1d.borrow().peek_line(0x2000).map(|(d, _)| d[0]),
            );
            let cu = reqs[req_base];
            assert_eq!(cu.opcode, 0x0B, "CleanUnique on the wire");
            assert!(
                cpu.pl2
                    .borrow()
                    .state_perm_upg
                    .iter()
                    .any(|s| s.valid && s.line_addr == 0x2000 && s.upgrade_id != 0),
                "identity-tagged request live behind the wire txn"
            );
            assert_eq!((cu.tgt_node, cu.src_node, cu.addr), (HOME, LOCAL, 0x2000));
            assert!(cu.allow_retry);
            for _ in 0..100 {
                sim.tick();
            }
            assert_eq!(tx_reqs(&ram).len(), req_base + 1, "no duplicate issue");
            assert_eq!(
                cpu.pl2.borrow().peek_coh_state(0x2000),
                CohState::SharedClean,
                "write held, no auto-grant"
            );

            // RXRSP Comp UniqueClean grants; the held store
            // lands and the line becomes UniqueDirty.
            let done_base = cpu.snoop_port.borrow().state_txn_done_count;
            let rsp_pulse_base = ram.borrow().credit_rsp_pulses;
            let r = rsp_in.clone();
            let comp = rsp(ChiRspOp::Comp, cu.txn_id, 0b010, 0);
            sim.tick_with(|| r.call(comp));
            for _ in 0..400 {
                sim.tick();
                if cpu.pl2.borrow().peek_coh_state(0x2000) == CohState::UniqueDirty {
                    break;
                }
            }
            assert_eq!(cpu.pl2.borrow().peek_coh_state(0x2000), CohState::UniqueDirty);
            assert!(
                !cpu.pl2
                    .borrow()
                    .state_perm_upg
                    .iter()
                    .any(|s| s.valid && s.line_addr == 0x2000),
                "matching grant retired the upgrade slot exactly once"
            );
            let (line, _cover) = cpu.pl2.borrow().peek_fresh(0x2000).expect("resident");
            assert_eq!(u64::from_le_bytes(line[0..8].try_into().unwrap()), 77);
            assert_eq!(cpu.snoop_port.borrow().state_txn_done_count, done_base + 1);
            assert_eq!(
                ram.borrow().credit_rsp_pulses,
                rsp_pulse_base + 1,
                "one RXRSP credit returned for the Comp"
            );

            // Duplicate Comp is a counted refusal, no second
            // grant and no new TXREQ.
            let errors = cpu.snoop_port.borrow().state_wire_error_count;
            let r = rsp_in.clone();
            sim.tick_with(|| r.call(comp));
            for _ in 0..50 {
                sim.tick();
            }
            assert_eq!(cpu.snoop_port.borrow().state_wire_error_count, errors + 1);
            assert_eq!(tx_reqs(&ram).len(), req_base + 1);
            assert_eq!(cpu.snoop_port.borrow().state_txn_done_count, done_base + 1);

            // Generic allocate issue: ReadClean fill assembles
            // through RXDAT CompData beats from the home into
            // the port fill record with the returned state.
            let fill_base = cpu.snoop_port.borrow().state_fill_count;
            let dat_pulse_base = ram.borrow().credit_dat_pulses;
            let t = txn_in.clone();
            sim.tick_with(|| t.call(txn(ChiReqOp::ReadClean, 0x3000)));
            for _ in 0..200 {
                sim.tick();
                if cpu.snoop_port.borrow().state_fill_count > fill_base {
                    break;
                }
            }
            let reqs = tx_reqs(&ram);
            let rc = *reqs.last().unwrap();
            assert_eq!(rc.opcode, 0x02, "ReadClean on the wire");
            assert_eq!(rc.addr, 0x3000);
            assert_eq!(cpu.snoop_port.borrow().state_fill_count, fill_base + 1);
            assert_eq!(cpu.snoop_port.borrow().state_last_fill_addr, 0x3000);
            assert_eq!(
                cpu.snoop_port.borrow().state_last_fill_state,
                CohState::UniqueClean
            );
            assert_eq!(cpu.snoop_port.borrow().state_last_fill_data[0], 0xA5);
            assert_eq!(cpu.snoop_port.borrow().state_last_fill_data[63], 0xB5);
            assert_eq!(
                ram.borrow().credit_dat_pulses,
                dat_pulse_base + 2,
                "two RXDAT credits returned"
            );

            // Generic copyback issue: WriteBackFull DBID phase
            // drives CopyBackWrData beats to the home, whose
            // Comp completes the transaction exactly once.
            let done_base = cpu.snoop_port.borrow().state_txn_done_count;
            let mut wb = txn(ChiReqOp::WriteBackFull, 0x4000);
            wb.data = [0x5A; 64];
            let t = txn_in.clone();
            sim.tick_with(|| t.call(wb));
            for _ in 0..400 {
                sim.tick();
                if cpu.snoop_port.borrow().state_txn_done_count > done_base {
                    break;
                }
            }
            let reqs = tx_reqs(&ram);
            let wbf = *reqs.last().unwrap();
            assert_eq!(wbf.opcode, 0x1B, "WriteBackFull on the wire");
            let beats = copyback_beats(&ram);
            assert_eq!(beats.len(), 2, "copyback beats");
            assert_eq!(beats[0].tgt_node, HOME);
            assert_eq!(beats[0].data, [0x5A5A_5A5A_5A5A_5A5A; 4]);
            assert_eq!(ram.borrow().peek_line(0x4000), [0x5A; 64]);
            assert_eq!(cpu.snoop_port.borrow().state_txn_done_count, done_base + 1);
            assert_eq!(cpu.snoop_port.borrow().state_wire.live_txns(), 0);
        })
        .expect("spawn");
    handle.join().expect("thread panicked");
}

/// Completion bypass (B3 PermUpdate integration): a
/// returned-state report held by a full PL2 absent-line
/// join buffer occupies the update stash; demand and grant
/// completions queued behind further reports must still
/// drain (a demand install frees a join entry), same-line
/// order against the held report is preserved, and every
/// completion delivers exactly once.
#[test]
fn txreq_completion_bypass_held_report() {
    let mut cov = Cov(BTreeSet::new());
    let mut w = up(8);
    // A/B: generic reports (update class). C: owner demand.
    // D: permission grant. G: owner demand for A's line,
    // issued after A pops (hazard serialization).
    let (id_a, _) = issue_pop(&mut w, txn(ChiReqOp::CleanUnique, 0x1000));
    let (id_b, _) = issue_pop(&mut w, txn(ChiReqOp::CleanUnique, 0x2000));
    let mut c_req = txn(ChiReqOp::CleanUnique, 0x3000);
    c_req.owner_valid = true;
    c_req.owner_id = 7;
    let (id_c, _) = issue_pop(&mut w, c_req);
    let mut d_req = txn(ChiReqOp::CleanUnique, 0x4000);
    d_req.upgrade_id = 0x77;
    let (id_d, _) = issue_pop(&mut w, d_req);
    for id in [id_a, id_b, id_c, id_d] {
        w.rx_rsp(rsp(ChiRspOp::Comp, id, 0b001, 0)).unwrap();
    }
    assert_eq!(w.done_pending(), 4);
    // A drains into the update stash and is held there.
    let a = w
        .take_completion(true, true, true, [false; 3], [0; 3])
        .expect("A drains first");
    assert_eq!(a.line_addr, 0x1000);
    cov.hit("held_report_stashed");
    let mut g_req = txn(ChiReqOp::CleanUnique, 0x1000);
    g_req.owner_valid = true;
    g_req.owner_id = 9;
    let (id_g, _) = issue_pop(&mut w, g_req);
    w.rx_rsp(rsp(ChiRspOp::Comp, id_g, 0b010, 0)).unwrap();
    assert_eq!(w.done_pending(), 4, "B, C, D, G queued");
    // Update stash held by A: C (demand) and D (grant)
    // bypass B; G must not overtake the held A report.
    let held = [false, true, false];
    let held_line = [0, 0x1000, 0];
    let c = w
        .take_completion(true, false, true, held, held_line)
        .expect("demand bypasses held report queue");
    assert_eq!((c.line_addr, c.owner_id), (0x3000, 7));
    cov.hit("demand_bypass");
    let d = w
        .take_completion(true, false, true, held, held_line)
        .expect("grant bypasses held report queue");
    assert_eq!((d.line_addr, d.upgrade_id), (0x4000, 0x77));
    cov.hit("grant_bypass");
    assert!(
        w.take_completion(true, false, true, held, held_line)
            .is_none(),
        "B waits for the update stash, G for same-line order"
    );
    assert_eq!(w.done_pending(), 2);
    cov.hit("same_line_order_held");
    // Stash frees: B then G, exactly once, queue empty.
    let b = w
        .take_completion(true, true, true, [false; 3], [0; 3])
        .expect("B drains after stash frees");
    assert_eq!(b.line_addr, 0x2000);
    let g = w
        .take_completion(true, true, true, [false; 3], [0; 3])
        .expect("G drains after B");
    assert_eq!((g.line_addr, g.owner_id), (0x1000, 9));
    assert!(w.pop_completion().is_none(), "exactly once");
    assert_eq!(w.live_txns(), 0);
    cov.hit("bypass_exactly_once");
    cov.close(&[
        "held_report_stashed",
        "demand_bypass",
        "grant_bypass",
        "same_line_order_held",
        "bypass_exactly_once",
    ]);
}
