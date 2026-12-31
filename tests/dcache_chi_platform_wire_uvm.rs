//! UVM-style verification of the CHI platform binding on the
//! wire adapter (PL2 spec 7.2): a narrow `ChiPlatformBinding`
//! (local 5, home 2, cap 2, NodeID 5 / TxnID 8 / DBID 8 /
//! PA 40) installed while the link is down drives every wire
//! encode/decode, the TxnID allocator and the issue
//! target/address checks. Expected opcode/Resp values are
//! CHI-E.b literals; flits are decoded with the narrow widths
//! and must name the bound local/home nodes, never the
//! production layout. Rebinding while Active refuses
//! `LinkBusy` unchanged; an invalid binding refuses `BadFlit`
//! unchanged; the legacy `configure` form keeps its cap clamp
//! and production widths.

use nova::cl::pl2_chi::{ChiReqOp, CohState, TxChannel};
use nova::cl::pl2_flit::*;
use std::collections::BTreeSet;

const LOCAL: u16 = 5;
const HOME: u16 = 2;
const SN: u16 = 9;
const NARROW: ChiLinkWidths = ChiLinkWidths {
    node_id_bits: 5,
    txn_id_bits: 8,
    dbid_bits: 8,
    pa_bits: 40,
};
const BINDING: ChiPlatformBinding = ChiPlatformBinding {
    local_node: LOCAL,
    home_node: HOME,
    cap: 2,
    widths: NARROW,
};

fn txn(op: ChiReqOp, addr: u64) -> WireTxnReq {
    WireTxnReq {
        space: 0,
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

fn rsp_narrow(op: ChiRspOp, txn_id: u16, resp: u8, dbid: u16) -> u64 {
    RspFlit {
        qos: 0,
        tgt_node: LOCAL,
        src_node: HOME,
        txn_id,
        op,
        resp,
        resp_err: RespErr::Ok,
        dbid,
        pcrd_type: 0,
    }
    .encode_with(NARROW)
    .unwrap()
}

fn dat_narrow(op: ChiDatOp, txn_id: u16, resp: u8, data_id: u8, byte: u8) -> [u64; 6] {
    let word = u64::from_le_bytes([byte; 8]);
    DatFlit {
        qos: 0,
        tgt_node: LOCAL,
        src_node: HOME,
        txn_id,
        op,
        resp,
        resp_err: RespErr::Ok,
        dbid: 0,
        data_id,
        be: u32::MAX,
        data: [word; 4],
    }
    .encode_with(NARROW)
    .unwrap()
}

fn snp_narrow(txn_id: u16, addr: u64) -> [u64; 2] {
    SnpFlit {
        ns: false,
        qos: 0,
        tgt_node: LOCAL,
        src_node: SN,
        txn_id,
        opcode: 0x01, // SnpShared
        addr,
        ret_to_src: true,
        fwd_node: 0,
        fwd_txn: 0,
        do_not_go_to_sd: false,
    }
    .encode_with(NARROW)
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
fn narrow_binding_drives_all_wire_channels() {
    let mut cov = Cov(BTreeSet::new());
    let mut w = ChiSnoopWire::DEFAULT;
    assert_eq!(w.binding(), ChiPlatformBinding::DEFAULT);
    assert_eq!(w.widths(), ChiLinkWidths::PRODUCTION);
    cov.hit("default_binding_production");

    // Install the narrow binding while Down + idle: binding,
    // widths and the credit bank all take the bound values.
    w.configure_binding(BINDING).unwrap();
    assert_eq!(w.binding(), BINDING);
    assert_eq!(w.widths(), NARROW);
    assert_eq!(w.local_node(), LOCAL);
    assert_eq!(w.home_node(), HOME);
    assert_eq!(w.tx_credit(TxChannel::Req), 2);
    assert_eq!(w.rx_snp_credit(), 2);
    cov.hit("narrow_binding_installed");

    w.activate().unwrap();
    // Reconfigure while Active refuses LinkBusy, binding and
    // credits unchanged, even for a valid binding.
    let other = ChiPlatformBinding {
        local_node: 6,
        home_node: 3,
        cap: 4,
        widths: NARROW,
    };
    assert_eq!(w.configure_binding(other), Err(WireError::LinkBusy));
    assert_eq!(w.binding(), BINDING);
    assert_eq!(w.tx_credit(TxChannel::Req), 2);
    cov.hit("reconfigure_active_link_busy");

    // TXREQ pop encodes narrow: tgt home, src local, bound
    // TxnID width.
    let mut req = txn(ChiReqOp::CleanUnique, 0x2000);
    req.exp_comp_ack = true;
    let id = w.issue_txn(req).unwrap();
    assert!(id < 256, "bound TxnID width");
    let words = w.pop_tx_req().expect("TXREQ sent");
    let flit = ReqFlit::decode_with(words, NARROW).unwrap();
    assert_eq!((flit.tgt_node, flit.src_node), (HOME, LOCAL));
    assert_eq!((flit.return_node, flit.return_txn), (HOME, id));
    assert_eq!(flit.txn_id, id);
    assert_eq!(flit.opcode, 0x0B, "CleanUnique opcode");
    assert_eq!(flit.addr, 0x2000);
    cov.hit("txreq_narrow");

    // Bound issue refusals: address outside PA 40 and an
    // endpoint target outside NodeID 5 refuse BadFlit with
    // no slot or identity consumed.
    assert_eq!(
        w.issue_txn(txn(ChiReqOp::CleanUnique, 1u64 << 40)),
        Err(WireError::BadFlit),
        "address outside bound PA width"
    );
    let mut nc = txn(ChiReqOp::ReadNoSnp, 0x5000);
    nc.size = 8;
    nc.tgt_node = 32;
    nc.tgt_valid = true;
    assert_eq!(
        w.issue_txn(nc),
        Err(WireError::BadFlit),
        "endpoint target outside bound node width"
    );
    assert_eq!(w.live_txns(), 1);
    cov.hit("issue_bound_refusals");

    // RXRSP Comp encoded narrow completes the transaction;
    // the owed CompAck pops on TXRSP encoded narrow.
    w.rx_rsp(rsp_narrow(ChiRspOp::Comp, id, 0b010, 0x5A))
        .unwrap();
    let done = w.pop_completion().expect("completion");
    assert_eq!(done.txn_id, id);
    assert_eq!(done.state, CohState::UniqueClean);
    let ack = RspFlit::decode_with(w.pop_tx_rsp().expect("CompAck sent"), NARROW).unwrap();
    assert_eq!(ack.op, ChiRspOp::CompAck);
    assert_eq!((ack.tgt_node, ack.src_node), (HOME, LOCAL));
    assert_eq!(ack.txn_id, 0x5A, "CompAck names the bound-width DBID");
    cov.hit("rxrsp_comp_txrsp_narrow");

    // RXDAT CompData beats encoded narrow assemble the fill.
    let id2 = w.issue_txn(txn(ChiReqOp::ReadClean, 0x3000)).unwrap();
    let flit2 = ReqFlit::decode_with(w.pop_tx_req().unwrap(), NARROW).unwrap();
    assert_eq!(
        (flit2.tgt_node, flit2.src_node, flit2.txn_id),
        (HOME, LOCAL, id2)
    );
    w.rx_dat(dat_narrow(ChiDatOp::CompData, id2, 0b001, 0b00, 0xA5))
        .unwrap();
    w.rx_dat(dat_narrow(ChiDatOp::CompData, id2, 0b001, 0b10, 0x5A))
        .unwrap();
    let done2 = w.pop_completion().expect("read completion");
    assert_eq!(done2.state, CohState::SharedClean);
    assert!(done2.data_valid);
    assert_eq!(done2.line_data[0], 0xA5);
    assert_eq!(done2.line_data[63], 0x5A);
    cov.hit("rxdat_compdata_narrow");

    // RXSNP encoded narrow is accepted; a data response pops
    // on TXDAT encoded narrow, a no-data response on TXRSP.
    let snoop = w.rx_snp(snp_narrow(0xAB, 0x4000)).unwrap();
    assert_eq!(snoop.line_addr, 0x4000);
    w.on_snoop_resp(WireSnoopResp {
        snoop_id: snoop.snoop_id,
        data_valid: true,
        line_data: [0x3C; 64],
        final_state: CohState::SharedClean,
        dirty_transfer: false,
    })
    .unwrap();
    for beat in 0..2 {
        let dat = DatFlit::decode_with(w.pop_tx_dat().expect("snoop data beat"), NARROW).unwrap();
        assert_eq!(dat.op, ChiDatOp::SnpRespData);
        assert_eq!((dat.tgt_node, dat.src_node, dat.txn_id), (SN, LOCAL, 0xAB));
        assert_eq!(dat.data_id, if beat == 0 { 0b00 } else { 0b10 });
        assert_eq!(dat.data[0], u64::from_le_bytes([0x3C; 8]));
    }
    let snoop2 = w.rx_snp(snp_narrow(0xCD, 0x6000)).unwrap();
    w.on_snoop_resp(WireSnoopResp {
        snoop_id: snoop2.snoop_id,
        data_valid: false,
        line_data: [0; 64],
        final_state: CohState::Invalid,
        dirty_transfer: false,
    })
    .unwrap();
    let rsp = RspFlit::decode_with(w.pop_tx_rsp().expect("snoop response"), NARROW).unwrap();
    assert_eq!(rsp.op, ChiRspOp::SnpResp);
    assert_eq!((rsp.tgt_node, rsp.src_node, rsp.txn_id), (SN, LOCAL, 0xCD));
    assert_eq!(rsp.resp, 0b000, "Resp=I");
    cov.hit("rxsnp_txdat_txrsp_narrow");

    // Drain to Down, then invalid bindings refuse BadFlit
    // with the narrow binding unchanged.
    w.take_rx_rsp_credit_returns();
    w.take_rx_dat_credit_returns();
    w.take_rx_snp_credit_returns();
    w.deactivate().unwrap();
    assert_eq!(w.link_state(), LinkState::Down);
    for bad in [
        ChiPlatformBinding {
            local_node: 32,
            ..BINDING
        },
        ChiPlatformBinding {
            home_node: 32,
            ..BINDING
        },
        ChiPlatformBinding {
            home_node: LOCAL,
            ..BINDING
        },
        ChiPlatformBinding { cap: 0, ..BINDING },
        ChiPlatformBinding { cap: 9, ..BINDING },
        ChiPlatformBinding {
            widths: ChiLinkWidths {
                txn_id_bits: 0,
                ..NARROW
            },
            ..BINDING
        },
        ChiPlatformBinding {
            widths: ChiLinkWidths {
                pa_bits: 0,
                ..NARROW
            },
            ..BINDING
        },
        ChiPlatformBinding {
            widths: ChiLinkWidths {
                node_id_bits: 0,
                ..NARROW
            },
            ..BINDING
        },
        ChiPlatformBinding {
            widths: ChiLinkWidths {
                txn_id_bits: 7,
                ..NARROW
            },
            ..BINDING
        },
        ChiPlatformBinding {
            widths: ChiLinkWidths {
                pa_bits: 53,
                ..NARROW
            },
            ..BINDING
        },
    ] {
        assert_eq!(w.configure_binding(bad), Err(WireError::BadFlit), "{bad:?}");
        assert_eq!(w.binding(), BINDING, "unchanged after {bad:?}");
    }
    cov.hit("invalid_binding_refused_unchanged");

    // The legacy form delegates with production widths and
    // its historical cap clamp (99 clamps to the 8-slot cap).
    w.configure(3, 64, 99).unwrap();
    assert_eq!(
        w.binding(),
        ChiPlatformBinding {
            local_node: 3,
            home_node: 64,
            cap: 8,
            widths: ChiLinkWidths::PRODUCTION,
        }
    );
    assert_eq!(w.configure(128, 64, 2), Err(WireError::BadFlit));
    assert_eq!(
        w.local_node(),
        3,
        "unchanged after refused legacy configure"
    );
    cov.hit("legacy_configure_clamp_production");

    cov.close(&[
        "default_binding_production",
        "narrow_binding_installed",
        "reconfigure_active_link_busy",
        "txreq_narrow",
        "issue_bound_refusals",
        "rxrsp_comp_txrsp_narrow",
        "rxdat_compdata_narrow",
        "rxsnp_txdat_txrsp_narrow",
        "invalid_binding_refused_unchanged",
        "legacy_configure_clamp_production",
    ]);
}

/// One issue/pop/Comp/pop-completion cycle under `widths`
/// (local 5, home 2); returns the allocated TxnID.
fn cycle(w: &mut ChiSnoopWire, widths: ChiLinkWidths, addr: u64) -> u16 {
    let id = w.issue_txn(txn(ChiReqOp::CleanUnique, addr)).unwrap();
    let flit = ReqFlit::decode_with(w.pop_tx_req().expect("TXREQ sent"), widths).unwrap();
    assert_eq!(flit.txn_id, id);
    w.grant_tx_req_credit(1);
    let comp = RspFlit {
        qos: 0,
        tgt_node: LOCAL,
        src_node: HOME,
        txn_id: id,
        op: ChiRspOp::Comp,
        resp: 0b010,
        resp_err: RespErr::Ok,
        dbid: 0,
        pcrd_type: 0,
    }
    .encode_with(widths)
    .unwrap();
    w.rx_rsp(comp).unwrap();
    assert_eq!(w.pop_completion().expect("completion").txn_id, id);
    id
}

#[test]
fn narrow_txn_allocator_wraps_inside_bound_width() {
    let mut w = ChiSnoopWire::DEFAULT;
    w.configure_binding(ChiPlatformBinding { cap: 8, ..BINDING })
        .unwrap();
    w.activate().unwrap();
    // 600 issue/complete cycles: every ID inside TxnID 8,
    // wrapping through the whole bound space more than twice.
    let mut seen = BTreeSet::new();
    for i in 0..600u32 {
        let id = cycle(&mut w, NARROW, 0x2000);
        assert!(id < 256, "cycle {i}: id {id} outside bound width");
        seen.insert(id);
    }
    assert_eq!(seen.len(), 256, "allocator wraps the bound ID space");
    assert_eq!(w.live_txns(), 0);
}

#[test]
fn configure_masks_allocator_cursor_into_bound_width() {
    // Production cycles advance the cursor past the narrow
    // space; installing the narrow binding masks it back.
    let mut w = ChiSnoopWire::DEFAULT;
    w.configure(LOCAL, HOME, 8).unwrap();
    w.activate().unwrap();
    for _ in 0..260 {
        cycle(&mut w, ChiLinkWidths::PRODUCTION, 0x2000);
    }
    w.take_rx_rsp_credit_returns();
    w.deactivate().unwrap();
    assert_eq!(w.link_state(), LinkState::Down);
    w.configure_binding(ChiPlatformBinding { cap: 8, ..BINDING })
        .unwrap();
    w.activate().unwrap();
    let id = cycle(&mut w, NARROW, 0x2000);
    assert_eq!(id, 260 & 0xFF, "cursor masked to bound TxnID width");
}

#[test]
fn allocator_never_aliases_a_live_id() {
    // 32 concurrently live transactions under TxnID 8: every
    // allocated identity is distinct and inside the bound
    // width, and each completes under its own identity.
    let mut w = ChiSnoopWire::DEFAULT;
    w.configure_binding(ChiPlatformBinding { cap: 8, ..BINDING })
        .unwrap();
    w.activate().unwrap();
    let mut live = Vec::new();
    for i in 0..32u64 {
        let id = w
            .issue_txn(txn(ChiReqOp::CleanUnique, 0x1_0000 + i * 0x1000))
            .unwrap();
        assert!(id < 256, "outside bound TxnID width");
        assert!(!live.contains(&id), "live identity aliased");
        live.push(id);
        let flit = ReqFlit::decode_with(w.pop_tx_req().expect("TXREQ sent"), NARROW).unwrap();
        assert_eq!(flit.txn_id, id);
        w.grant_tx_req_credit(1);
    }
    assert_eq!(w.live_txns(), 32);
    for id in live {
        w.rx_rsp(rsp_narrow(ChiRspOp::Comp, id, 0b010, 0)).unwrap();
    }
    let mut done = Vec::new();
    while let Some(d) = w.pop_completion() {
        done.push(d.txn_id);
    }
    assert_eq!(done.len(), 32, "exactly-once per live identity");
    assert_eq!(w.live_txns(), 0);
}
