//! UVM-style verification of the CHI platform binding slice A
//! (PL2 spec section 7.2): `ChiLinkWidths` /
//! `ChiPlatformBinding` validation, width-bound flit
//! encode/decode for all four flit kinds, the named DVM
//! narrow-TxnID refusal, and width-bound endpoint-range
//! install. Block level only: the DUT is `pl2_flit` itself,
//! no composed core or LSQ.
//!
//! Scoreboard discipline: production expected words are
//! literals packed by hand from the field order (QoS first,
//! LSB-first), never recomputed through the encoder under
//! test, so the production delegation is pinned
//! byte-identically. Narrow/wide bindings are checked by
//! exact roundtrip plus field-too-wide refusals: a value
//! that does not fit its bound width refuses, never
//! truncates.

use nova::cl::pl2_flit::*;
use std::collections::BTreeSet;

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

/// Narrow platform binding: NodeID 5, TxnID 8, DBID 8, PA 40.
const NARROW: ChiLinkWidths = ChiLinkWidths {
    node_id_bits: 5,
    txn_id_bits: 8,
    dbid_bits: 8,
    pa_bits: 40,
};

fn widths(node: u32, txn: u32, dbid: u32, pa: u32) -> ChiLinkWidths {
    ChiLinkWidths {
        node_id_bits: node,
        txn_id_bits: txn,
        dbid_bits: dbid,
        pa_bits: pa,
    }
}

fn req(node: u16, txn: u16, addr: u64) -> ReqFlit {
    ReqFlit {
        ns: true,
        qos: 15,
        tgt_node: node,
        src_node: 1,
        txn_id: txn,
        return_node: node / 2,
        return_txn: txn / 2,
        opcode: 0x07, // ReadUnique
        addr,
        size: 6,
        order: 0b11,
        mem_attr: 0x1f,
        allow_retry: true,
        pcrd_type: 15,
        exp_comp_ack: true,
        excl: true,
    }
}

fn rsp(node: u16, txn: u16, dbid: u16) -> RspFlit {
    RspFlit {
        qos: 15,
        tgt_node: node,
        src_node: 1,
        txn_id: txn,
        op: ChiRspOp::CompDBIDResp,
        resp: 7,
        resp_err: RespErr::NonDataError,
        dbid,
        pcrd_type: 15,
    }
}

fn dat(node: u16, txn: u16, dbid: u16) -> DatFlit {
    DatFlit {
        qos: 15,
        tgt_node: node,
        src_node: 1,
        txn_id: txn,
        op: ChiDatOp::CompData,
        resp: 7,
        resp_err: RespErr::NonDataError,
        dbid,
        data_id: 3,
        be: 0xffff_ffff,
        data: [0x0123_4567_89ab_cdef, 0xfedc_ba98_7654_3210, 0, u64::MAX],
    }
}

fn snp(node: u16, txn: u16, addr: u64) -> SnpFlit {
    SnpFlit {
        ns: true,
        qos: 15,
        tgt_node: node,
        src_node: 1,
        txn_id: txn,
        opcode: 0x17, // SnpUniqueFwd
        addr,
        ret_to_src: true,
        fwd_node: node / 2,
        fwd_txn: txn / 2,
        do_not_go_to_sd: true,
    }
}

fn range(home_node: u16, base: u64, limit: u64) -> EndpointRange {
    EndpointRange {
        base,
        limit,
        space: 0,
        home_node,
        order_domain: 7,
        max_width: 16,
        snoopable: false,
        excl_supported: true,
        force_endpoint_order: false,
    }
}

#[test]
fn production_widths_and_binding_defaults() {
    let mut cov = Cov(BTreeSet::new());
    let prod = ChiLinkWidths::PRODUCTION;
    assert_eq!(prod, widths(7, 10, 10, 50));
    assert_eq!(prod.validate(), Ok(()));
    // Packed budgets: REQ 29+21+20+50, RSP 18+14+10+10,
    // DAT header 15+14+10+10, SNP 12+21+20+50.
    assert_eq!(prod.req_bits(), 120);
    assert_eq!(prod.rsp_bits(), 52);
    assert_eq!(prod.dat_header_bits(), 49);
    assert_eq!(prod.snp_bits(), 103);
    assert_eq!(prod.node_mask(), 0x7f);
    assert_eq!(prod.txn_mask(), 0x3ff);
    assert_eq!(prod.dbid_mask(), 0x3ff);
    assert_eq!(prod.pa_mask(), (1u64 << 50) - 1);
    assert!(prod.fits_node(127) && !prod.fits_node(128));
    assert!(prod.fits_txn(1023) && !prod.fits_txn(1024));
    assert!(prod.fits_dbid(1023) && !prod.fits_dbid(1024));
    assert!(prod.fits_pa((1u64 << 50) - 1) && !prod.fits_pa(1u64 << 50));
    cov.hit("production_widths");

    assert_eq!(NARROW.validate(), Ok(()));
    assert_eq!(NARROW.node_mask(), 0x1f);
    assert_eq!(NARROW.txn_mask(), 0xff);
    assert_eq!(NARROW.dbid_mask(), 0xff);
    assert_eq!(NARROW.pa_mask(), (1u64 << 40) - 1);
    assert!(NARROW.fits_node(31) && !NARROW.fits_node(32));
    assert!(NARROW.fits_txn(255) && !NARROW.fits_txn(256));
    assert!(NARROW.fits_dbid(255) && !NARROW.fits_dbid(256));
    assert!(NARROW.fits_pa((1u64 << 40) - 1) && !NARROW.fits_pa(1u64 << 40));
    cov.hit("narrow_masks_fits");

    let def = ChiPlatformBinding::DEFAULT;
    assert_eq!(def.local_node, 1);
    assert_eq!(def.home_node, 0);
    assert_eq!(def.cap, 8);
    assert_eq!(def.widths, prod);
    assert_eq!(def.validate(), Ok(()));
    // The pure re-export names the same types, so a CL body
    // can spell the binding `pure::...`.
    let pure_widths: pure::ChiLinkWidths = prod;
    let pure_binding: pure::ChiPlatformBinding = def;
    assert_eq!(pure_widths, prod);
    assert_eq!(pure_binding, def);
    cov.hit("binding_default");
    cov.close(&["production_widths", "narrow_masks_fits", "binding_default"]);
}

#[test]
fn production_roundtrip_byte_identical() {
    let mut cov = Cov(BTreeSet::new());
    // Widest production fields; expected words are hand-packed
    // literals (LSB-first field order), pinning the layout the
    // plain encode/decode forms have always produced.
    let r = req(127, 1023, (1u64 << 50) - 1);
    let r_words = [0xfff0_effb_fffc_0fffu64, 0x00ff_ffbf_ffff_ffff];
    assert_eq!(r.encode(), Ok(r_words));
    assert_eq!(r.encode_with(ChiLinkWidths::PRODUCTION), Ok(r_words));
    assert_eq!(ReqFlit::decode(r_words), Ok(r));
    assert_eq!(
        ReqFlit::decode_with(r_words, ChiLinkWidths::PRODUCTION),
        Ok(r)
    );
    cov.hit("req_production");

    let s = rsp(127, 1023, 1023);
    let s_word = 0x000f_fffe_5ffc_0fffu64;
    assert_eq!(s.encode(), Ok(s_word));
    assert_eq!(s.encode_with(ChiLinkWidths::PRODUCTION), Ok(s_word));
    assert_eq!(RspFlit::decode(s_word), Ok(s));
    assert_eq!(
        RspFlit::decode_with(s_word, ChiLinkWidths::PRODUCTION),
        Ok(s)
    );
    cov.hit("rsp_production");

    let d = dat(127, 1023, 1023);
    let d_words = [
        0x0001_ffff_4ffc_0fffu64,
        0xffff_ffff,
        0x0123_4567_89ab_cdef,
        0xfedc_ba98_7654_3210,
        0,
        u64::MAX,
    ];
    assert_eq!(d.encode(), Ok(d_words));
    assert_eq!(d.encode_with(ChiLinkWidths::PRODUCTION), Ok(d_words));
    assert_eq!(DatFlit::decode(d_words), Ok(d));
    assert_eq!(
        DatFlit::decode_with(d_words, ChiLinkWidths::PRODUCTION),
        Ok(d)
    );
    cov.hit("dat_production");

    let n = snp(127, 1023, (1u64 << 50) - 1);
    let n_words = [0xffff_ffff_7ffc_0fffu64, 0x0000_006f_fbff_ffff];
    assert_eq!(n.encode(), Ok(n_words));
    assert_eq!(n.encode_with(ChiLinkWidths::PRODUCTION), Ok(n_words));
    assert_eq!(SnpFlit::decode(n_words), Ok(n));
    assert_eq!(
        SnpFlit::decode_with(n_words, ChiLinkWidths::PRODUCTION),
        Ok(n)
    );
    cov.hit("snp_production");
    cov.close(&[
        "req_production",
        "rsp_production",
        "dat_production",
        "snp_production",
    ]);
}

#[test]
fn narrow_and_wide_widths_roundtrip_all_flits() {
    let mut cov = Cov(BTreeSet::new());
    // Narrow binding at its widest field values.
    let r = req(31, 255, (1u64 << 40) - 1);
    let r_words = r.encode_with(NARROW).unwrap();
    assert_ne!(r_words, r.encode().unwrap(), "layout re-binds");
    assert_eq!(ReqFlit::decode_with(r_words, NARROW), Ok(r));

    let s = rsp(31, 255, 255);
    let s_word = s.encode_with(NARROW).unwrap();
    assert_ne!(s_word, s.encode().unwrap(), "layout re-binds");
    assert_eq!(RspFlit::decode_with(s_word, NARROW), Ok(s));

    let d = dat(31, 255, 255);
    let d_words = d.encode_with(NARROW).unwrap();
    assert_eq!(DatFlit::decode_with(d_words, NARROW), Ok(d));
    assert_eq!(d_words[1..], d.encode().unwrap()[1..], "BE/data fixed");

    let n = snp(31, 255, (1u64 << 40) - 1);
    let n_words = n.encode_with(NARROW).unwrap();
    assert_eq!(SnpFlit::decode_with(n_words, NARROW), Ok(n));
    cov.hit("narrow_roundtrip");

    // Widest legal ID binding (NodeID 11, TxnID/DBID 12) with
    // a 32-bit PA: RSP packs to exactly its 64-bit budget.
    let wide = widths(11, 12, 12, 32);
    assert_eq!(wide.validate(), Ok(()));
    assert_eq!(wide.rsp_bits(), 64);
    let r = req(2047, 4095, (1u64 << 32) - 1);
    assert_eq!(
        ReqFlit::decode_with(r.encode_with(wide).unwrap(), wide),
        Ok(r)
    );
    let s = rsp(2047, 4095, 4095);
    assert_eq!(
        RspFlit::decode_with(s.encode_with(wide).unwrap(), wide),
        Ok(s)
    );
    let d = dat(2047, 4095, 4095);
    assert_eq!(
        DatFlit::decode_with(d.encode_with(wide).unwrap(), wide),
        Ok(d)
    );
    let n = snp(2047, 4095, (1u64 << 32) - 1);
    assert_eq!(
        SnpFlit::decode_with(n.encode_with(wide).unwrap(), wide),
        Ok(n)
    );
    cov.hit("wide_roundtrip");

    // DVM at exactly TxnID 10 bits: the payload packing fits.
    let dvm_widths = widths(5, 10, 8, 40);
    let dvm = SnpFlit::dvm(5, 31, 0, 1023, 4, 1, 63, (1u64 << 40) - 1).unwrap();
    let back = SnpFlit::decode_with(dvm.encode_with(dvm_widths).unwrap(), dvm_widths).unwrap();
    assert_eq!(back, dvm);
    assert_eq!(back.dvm_payload(), Some((4, 1, 63)));
    cov.hit("dvm_txn10");
    cov.close(&["narrow_roundtrip", "wide_roundtrip", "dvm_txn10"]);
}

#[test]
fn narrow_field_too_wide_refusals() {
    let mut cov = Cov(BTreeSet::new());
    // Every bound-width field refuses one past its narrow max.
    let base_req = req(31, 255, (1u64 << 40) - 1);
    for bad in [
        ReqFlit {
            tgt_node: 32,
            ..base_req
        },
        ReqFlit {
            src_node: 32,
            ..base_req
        },
        ReqFlit {
            txn_id: 256,
            ..base_req
        },
        ReqFlit {
            return_node: 32,
            ..base_req
        },
        ReqFlit {
            return_txn: 256,
            ..base_req
        },
        ReqFlit {
            addr: 1u64 << 40,
            ..base_req
        },
    ] {
        assert_eq!(bad.encode_with(NARROW), Err(FlitError::BadFlit));
        // The same values are legal production fields: the
        // refusal is the binding, not the flit.
        assert!(bad.encode().is_ok());
    }
    cov.hit("req_too_wide");

    let base_rsp = rsp(31, 255, 255);
    for bad in [
        RspFlit {
            tgt_node: 32,
            ..base_rsp
        },
        RspFlit {
            src_node: 32,
            ..base_rsp
        },
        RspFlit {
            txn_id: 256,
            ..base_rsp
        },
        RspFlit {
            dbid: 256,
            ..base_rsp
        },
    ] {
        assert_eq!(bad.encode_with(NARROW), Err(FlitError::BadFlit));
        assert!(bad.encode().is_ok());
    }
    cov.hit("rsp_too_wide");

    let base_dat = dat(31, 255, 255);
    for bad in [
        DatFlit {
            tgt_node: 32,
            ..base_dat
        },
        DatFlit {
            src_node: 32,
            ..base_dat
        },
        DatFlit {
            txn_id: 256,
            ..base_dat
        },
        DatFlit {
            dbid: 256,
            ..base_dat
        },
    ] {
        assert_eq!(bad.encode_with(NARROW), Err(FlitError::BadFlit));
        assert!(bad.encode().is_ok());
    }
    cov.hit("dat_too_wide");

    let base_snp = snp(31, 255, (1u64 << 40) - 1);
    for bad in [
        SnpFlit {
            tgt_node: 32,
            ..base_snp
        },
        SnpFlit {
            src_node: 32,
            ..base_snp
        },
        SnpFlit {
            txn_id: 256,
            ..base_snp
        },
        SnpFlit {
            addr: 1u64 << 40,
            ..base_snp
        },
        SnpFlit {
            fwd_node: 32,
            ..base_snp
        },
        SnpFlit {
            fwd_txn: 256,
            ..base_snp
        },
    ] {
        assert_eq!(bad.encode_with(NARROW), Err(FlitError::BadFlit));
        assert!(bad.encode().is_ok());
    }
    cov.hit("snp_too_wide");

    // Illegal widths refuse on both encode and decode, and a
    // nonzero reserved bit above the narrow packed size is a
    // protocol error under the narrow layout.
    let illegal = widths(11, 12, 12, 52);
    assert_eq!(base_req.encode_with(illegal), Err(FlitError::BadFlit));
    assert_eq!(
        ReqFlit::decode_with([0; 2], illegal),
        Err(FlitError::BadFlit)
    );
    assert_eq!(base_rsp.encode_with(illegal), Err(FlitError::BadFlit));
    assert_eq!(RspFlit::decode_with(0, illegal), Err(FlitError::BadFlit));
    assert_eq!(base_dat.encode_with(illegal), Err(FlitError::BadFlit));
    assert_eq!(
        DatFlit::decode_with([0; 6], illegal),
        Err(FlitError::BadFlit)
    );
    assert_eq!(base_snp.encode_with(illegal), Err(FlitError::BadFlit));
    assert_eq!(
        SnpFlit::decode_with([0; 2], illegal),
        Err(FlitError::BadFlit)
    );
    let mut rsp_word = base_rsp.encode_with(NARROW).unwrap();
    rsp_word |= 1u64 << NARROW.rsp_bits();
    assert_eq!(
        RspFlit::decode_with(rsp_word, NARROW),
        Err(FlitError::BadFlit)
    );
    let mut snp_words = base_snp.encode_with(NARROW).unwrap();
    snp_words[1] |= 1u64 << (NARROW.snp_bits() - 64);
    assert_eq!(
        SnpFlit::decode_with(snp_words, NARROW),
        Err(FlitError::BadFlit)
    );
    cov.hit("illegal_widths_and_reserved");

    // DVM under a TxnID width below 10 bits refuses by name,
    // on encode and on decode, even for a payload whose tid
    // would fit the truncated field.
    let dvm = SnpFlit::dvm(0, 1, 31, 255, 0, 1, 0, 0x1000).unwrap();
    assert_eq!(
        dvm.encode_with(NARROW),
        Err(FlitError::DvmTxnWidthTooNarrow)
    );
    assert_eq!(
        dvm.encode_with(widths(5, 9, 8, 40)),
        Err(FlitError::DvmTxnWidthTooNarrow)
    );
    assert!(dvm.encode().is_ok(), "production DVM unaffected");
    // Hand-build the narrow-layout DVM words the encoder
    // refuses to emit: opcode field at bit 4+5+5+8 = 22.
    let mut words = base_snp.encode_with(NARROW).unwrap();
    words[0] &= !(0x1fu64 << 22);
    words[0] |= (SNP_OP_DVM as u64) << 22;
    assert_eq!(
        SnpFlit::decode_with(words, NARROW),
        Err(FlitError::DvmTxnWidthTooNarrow)
    );
    cov.hit("dvm_narrow_named");
    cov.close(&[
        "req_too_wide",
        "rsp_too_wide",
        "dat_too_wide",
        "snp_too_wide",
        "illegal_widths_and_reserved",
        "dvm_narrow_named",
    ]);
}

#[test]
fn invalid_width_combos_refused() {
    let mut cov = Cov(BTreeSet::new());
    // Each field one step outside its legal range.
    for bad in [
        widths(0, 10, 10, 50),
        widths(12, 10, 10, 50),
        widths(7, 7, 10, 50),
        widths(7, 13, 10, 50),
        widths(7, 10, 7, 50),
        widths(7, 10, 13, 50),
        widths(7, 10, 10, 31),
        widths(7, 10, 10, 53),
    ] {
        assert_eq!(bad.validate(), Err(FlitError::BadFlit), "{bad:?}");
    }
    cov.hit("range_refusals");

    // Packed-budget overflow inside the legal ranges: the
    // widest IDs with the widest PA overflow the REQ budget
    // (29+33+24+52 = 138 > 128).
    let req_over = widths(11, 12, 8, 52);
    assert_eq!(req_over.req_bits(), 138);
    assert_eq!(req_over.validate(), Err(FlitError::BadFlit));
    // Exactly at every budget is legal: REQ 128, RSP 64,
    // DAT header 61, SNP 111.
    let at_budget = widths(11, 12, 12, 42);
    assert_eq!(at_budget.req_bits(), 128);
    assert_eq!(at_budget.rsp_bits(), 64);
    assert_eq!(at_budget.dat_header_bits(), 61);
    assert_eq!(at_budget.snp_bits(), 111);
    assert_eq!(at_budget.validate(), Ok(()));
    // One PA bit past the REQ budget refuses again.
    assert_eq!(widths(11, 12, 12, 43).validate(), Err(FlitError::BadFlit));
    // The RSP/DAT/SNP formulas guard their budgets too; the
    // combinations that overflow them sit outside the legal
    // field ranges (inside them RSP peaks at exactly 64, DAT
    // header at 61, SNP at 121), and validate refuses them.
    let rsp_over = widths(12, 12, 12, 32);
    assert_eq!(rsp_over.rsp_bits(), 66);
    assert_eq!(rsp_over.validate(), Err(FlitError::BadFlit));
    let dat_over = widths(13, 12, 12, 32);
    assert_eq!(dat_over.dat_header_bits(), 65);
    assert_eq!(dat_over.validate(), Err(FlitError::BadFlit));
    let snp_over = widths(11, 12, 8, 60);
    assert_eq!(snp_over.snp_bits(), 129);
    assert_eq!(snp_over.validate(), Err(FlitError::BadFlit));
    cov.hit("budget_refusals");

    // Legal extremes and absurd field values: validate
    // refuses without overflowing, masks saturate.
    assert_eq!(widths(1, 8, 8, 32).validate(), Ok(()));
    assert_eq!(widths(11, 12, 12, 32).validate(), Ok(()));
    let absurd = widths(u32::MAX, u32::MAX, u32::MAX, u32::MAX);
    assert_eq!(absurd.validate(), Err(FlitError::BadFlit));
    assert_eq!(absurd.node_mask(), u64::MAX);
    assert!(absurd.fits_pa(u64::MAX));
    cov.hit("extremes");
    cov.close(&["range_refusals", "budget_refusals", "extremes"]);
}

#[test]
fn binding_validation() {
    let mut cov = Cov(BTreeSet::new());
    let narrow_binding = ChiPlatformBinding {
        local_node: 31,
        home_node: 0,
        cap: 8,
        widths: NARROW,
    };
    assert_eq!(narrow_binding.validate(), Ok(()));
    assert_eq!(
        ChiPlatformBinding {
            cap: 1,
            ..narrow_binding
        }
        .validate(),
        Ok(())
    );
    cov.hit("binding_ok");

    for bad in [
        // Local and home are the same node.
        ChiPlatformBinding {
            home_node: 31,
            ..narrow_binding
        },
        // Credit cap outside 1..=8.
        ChiPlatformBinding {
            cap: 0,
            ..narrow_binding
        },
        ChiPlatformBinding {
            cap: 9,
            ..narrow_binding
        },
        // Node identities outside the bound NodeID width.
        ChiPlatformBinding {
            local_node: 32,
            ..narrow_binding
        },
        ChiPlatformBinding {
            home_node: 32,
            ..narrow_binding
        },
        // Illegal widths refuse through the binding.
        ChiPlatformBinding {
            widths: widths(11, 12, 12, 52),
            ..narrow_binding
        },
    ] {
        assert_eq!(bad.validate(), Err(FlitError::BadFlit), "{bad:?}");
    }
    // The same node identities are legal production nodes:
    // the refusal is the narrow binding, not the identity.
    assert_eq!(
        ChiPlatformBinding {
            local_node: 32,
            home_node: 127,
            cap: 8,
            widths: ChiLinkWidths::PRODUCTION,
        }
        .validate(),
        Ok(())
    );
    cov.hit("binding_refusals");
    cov.close(&["binding_ok", "binding_refusals"]);
}

#[test]
fn endpoint_install_widths() {
    let mut cov = Cov(BTreeSet::new());
    // Home at the narrow max installs and classifies.
    let mut map = EndpointMap::<4>::new();
    assert_eq!(map.install_with(range(31, 0x1000, 0x2000), NARROW), Ok(0));
    assert_eq!(map.range_count(), 1);
    let hit = map.lookup(0, 0x1000, 8, 0b001, false, 0).unwrap();
    assert_eq!(hit.range, Some(0));
    assert_eq!(hit.home_node, Some(31));
    // Overlap still refuses under the narrow binding.
    assert_eq!(
        map.install_with(range(31, 0x1800, 0x2800), NARROW),
        Err(FlitError::BadEndpointMap)
    );
    cov.hit("install_narrow_ok");

    // A home outside the narrow NodeID width refuses and
    // installs nothing; the same range installs under the
    // production delegation (`install` / `add`).
    let mut narrow_map = EndpointMap::<4>::new();
    assert_eq!(
        narrow_map.install_with(range(32, 0x1000, 0x2000), NARROW),
        Err(FlitError::BadEndpointMap)
    );
    assert_eq!(
        narrow_map.install_with(range(127, 0x1000, 0x2000), NARROW),
        Err(FlitError::BadEndpointMap)
    );
    assert_eq!(narrow_map.range_count(), 0);
    let mut prod_map = EndpointMap::<4>::new();
    assert_eq!(prod_map.install(range(127, 0x1000, 0x2000)), Ok(0));
    let mut prod_map2 = EndpointMap::<4>::new();
    assert_eq!(prod_map2.add(range(127, 0x1000, 0x2000)), Ok(0));
    // A home outside even the production width refuses.
    let mut prod_map3 = EndpointMap::<4>::new();
    assert_eq!(
        prod_map3.install(range(128, 0x1000, 0x2000)),
        Err(FlitError::BadEndpointMap)
    );
    cov.hit("install_home_width");

    // The range limit must fit the bound PA width: exactly
    // 2^40 installs under the narrow binding, past it refuses.
    let mut pa_map = EndpointMap::<4>::new();
    assert_eq!(
        pa_map.install_with(range(31, (1u64 << 40) - 0x1000, 1u64 << 40), NARROW),
        Ok(0)
    );
    let mut pa_map2 = EndpointMap::<4>::new();
    assert_eq!(
        pa_map2.install_with(
            range(31, (1u64 << 40) - 0x1000, (1u64 << 40) + 0x1000),
            NARROW
        ),
        Err(FlitError::BadEndpointMap)
    );
    cov.hit("install_pa_width");

    // Illegal widths refuse the install; the step and
    // add_with forms carry the same validation for CL/host.
    let mut bad_map = EndpointMap::<4>::new();
    assert_eq!(
        bad_map.install_with(range(31, 0x1000, 0x2000), widths(11, 12, 12, 52)),
        Err(FlitError::BadEndpointMap)
    );
    assert_eq!(bad_map.range_count(), 0);
    let (step_map, r) = EndpointMap::<4>::EMPTY.add_step_with(range(31, 0x1000, 0x2000), NARROW);
    assert_eq!(r, Ok(0));
    assert_eq!(step_map.range_count(), 1);
    let (_, r) = EndpointMap::<4>::EMPTY.add_step_with(range(32, 0x1000, 0x2000), NARROW);
    assert_eq!(r, Err(FlitError::BadEndpointMap));
    let mut add_map = EndpointMap::<4>::new();
    assert_eq!(add_map.add_with(range(31, 0x1000, 0x2000), NARROW), Ok(0));
    cov.hit("install_forms");
    cov.close(&[
        "install_narrow_ok",
        "install_home_width",
        "install_pa_width",
        "install_forms",
    ]);
}
