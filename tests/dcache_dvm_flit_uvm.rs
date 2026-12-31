//! UVM-style verification of DVM flit routing (PL2 spec 5.3):
//! RXSNP DVM payload packing, two-part join in the wire
//! adapter, completion as TXRSP SnpResp Resp=I, and the
//! composed-CPU path through `SnoopPortCL` into PL2 and the
//! real DVM participants.
//!
//! Adapter-directed scenarios drive `ChiSnoopWire` as the
//! peer would (flit words in, flit words out, credit pulses
//! counted); expected opcode/Resp values are CHI literals,
//! never recomputed through the encoder under test. The
//! composed scenario drives the same flits through the sole
//! external wire and checks departure, participant effect
//! and credit returns on the home log.

use nova::cl::bac_v2::BACV2;
use nova::cl::o3_cpu::{O3Cpu, SnoopPortCL};
use nova::cl::pl2_cache::{DVM_OP_BP_INV, DVM_OP_SYNC};
use nova::cl::pl2_chi::{CohState, SnoopOp};
use nova::cl::pl2_flit::*;
use nova::tb::chi_home::{bind_chi_home, ChiHomeMemCL};
use ratchet::{bind, Caller, Sim};

const LOCAL: u16 = 3;
const HOME: u16 = 64;

fn dvm_words(src: u16, txn: u16, op: u8, part: u8, tid: usize, addr: u64) -> [u64; 2] {
    SnpFlit::dvm(0, LOCAL, src, txn, op, part, tid, addr)
        .unwrap()
        .encode()
        .unwrap()
}

fn up(cap: u8) -> ChiSnoopWire {
    let mut w = ChiSnoopWire::new(LOCAL, HOME, cap);
    w.activate().unwrap();
    w
}

fn snoop_resp(id: u16) -> WireSnoopResp {
    WireSnoopResp {
        snoop_id: id,
        data_valid: false,
        line_data: [0; 64],
        final_state: CohState::Invalid,
        dirty_transfer: false,
    }
}

#[test]
fn dvm_payload_packing_roundtrip_and_refusals() {
    // Every operation, both parts, widest tid and address:
    // addr is the operation address, fwd_txn[2:0]=op,
    // fwd_txn[3]=part, fwd_txn[9:4]=tid, reserved fields 0.
    for op in 0..=4u8 {
        for part in 0..=1u8 {
            let addr = (1u64 << 50) - 1;
            let flit = SnpFlit::dvm(5, LOCAL, HOME, 777, op, part, 63, addr).unwrap();
            assert_eq!(flit.opcode, 0x0D, "SnpDVM opcode");
            assert_eq!(
                flit.fwd_txn,
                (op as u16) | ((part as u16) << 3) | (63u16 << 4)
            );
            assert_eq!(flit.fwd_node, 0);
            assert!(!flit.ret_to_src && !flit.do_not_go_to_sd);
            let back = SnpFlit::decode(flit.encode().unwrap()).unwrap();
            assert_eq!(back, flit);
            assert!(back.is_dvm());
            assert_eq!(back.snoop_op(), None);
            assert_eq!(back.dvm_payload(), Some((op, part, 63)));
        }
    }
    // Unaligned operation address and tid 0 pack exactly.
    let flit = SnpFlit::dvm(0, LOCAL, HOME, 1, DVM_OP_SYNC, 0, 0, 0x12345).unwrap();
    assert_eq!(flit.dvm_payload(), Some((DVM_OP_SYNC, 0, 0)));
    assert_eq!(
        SnpFlit::decode(flit.encode().unwrap()).unwrap().addr,
        0x12345
    );

    // Encode refuses what the packing cannot carry, never
    // truncates: operation above the profile set, part above
    // 1, tid at or above the 6-bit bound.
    assert_eq!(
        SnpFlit::dvm(0, LOCAL, HOME, 1, 5, 0, 0, 0),
        Err(FlitError::BadFlit)
    );
    assert_eq!(
        SnpFlit::dvm(0, LOCAL, HOME, 1, 0, 2, 0, 0),
        Err(FlitError::BadFlit)
    );
    assert_eq!(
        SnpFlit::dvm(0, LOCAL, HOME, 1, 0, 0, 64, 0),
        Err(FlitError::BadFlit)
    );
    assert_eq!(
        SnpFlit::dvm(0, LOCAL, HOME, 1, 0, 0, 1000, 0),
        Err(FlitError::BadFlit)
    );

    // Wire intake refuses a nonzero reserved field or an
    // operation above the set: BadFlit, counted, arrival
    // credit returned, no identity allocated.
    let mut w = up(8);
    let base = SnpFlit::decode(dvm_words(HOME, 10, 0, 0, 1, 0x1000)).unwrap();
    let mut cases = Vec::new();
    let mut f = base;
    f.fwd_node = 1;
    cases.push(f);
    let mut f = base;
    f.ret_to_src = true;
    cases.push(f);
    let mut f = base;
    f.do_not_go_to_sd = true;
    cases.push(f);
    let mut f = base;
    f.fwd_txn = 5; // op 5, part 0, tid 0
    cases.push(f);
    let mut f = base;
    f.fwd_txn = 7 | (1 << 3); // op 7, part 1, tid 0
    cases.push(f);
    for f in cases {
        assert_eq!(f.dvm_payload(), None);
        assert_eq!(w.rx_snp(f.encode().unwrap()), Err(WireError::BadFlit));
        assert_eq!(w.live_dvms(), 0);
        assert_eq!(w.rx_snp_credit(), 8, "refusal returned its credit");
    }
    assert_eq!(w.dvm_refused, 5);
    assert_eq!(w.proto_errors, 5);
    assert_eq!(w.take_rx_snp_credit_returns(), 5);

    // Wrong target is refused before payload routing, still
    // counted as a DVM refusal with its credit returned.
    let mut wrong = base;
    wrong.tgt_node = 9;
    assert_eq!(
        w.rx_snp(wrong.encode().unwrap()),
        Err(WireError::WrongTarget)
    );
    assert_eq!(w.dvm_refused, 6);
    assert_eq!(w.take_rx_snp_credit_returns(), 1);

    // Link-down and credit rules match the snoop path: a
    // down link consumes no credit. The first part returns
    // its credit on acceptance (identity storage secured),
    // so even a one-credit link carries both parts; the
    // joining part's credit returns at completion.
    let mut down = ChiSnoopWire::new(LOCAL, HOME, 4);
    assert_eq!(
        down.rx_snp(dvm_words(HOME, 11, DVM_OP_SYNC, 0, 0, 0)),
        Err(WireError::LinkDown)
    );
    assert_eq!(down.rx_snp_credit(), 4);
    assert_eq!(down.take_rx_snp_credit_returns(), 0);
    let mut w = up(1);
    let req = w.rx_snp(dvm_words(HOME, 12, DVM_OP_SYNC, 0, 0, 0)).unwrap();
    assert_eq!(w.rx_snp_credit(), 1, "first part credit returned");
    assert_eq!(w.take_rx_snp_credit_returns(), 1);
    w.rx_snp(dvm_words(HOME, 12, DVM_OP_SYNC, 1, 0, 0)).unwrap();
    assert_eq!(w.rx_snp_credit(), 0, "joining part credit held");
    w.on_dvm_resp(WireDvmResp {
        dvm_id: req.dvm.dvm_id,
        op: DVM_OP_SYNC,
    })
    .unwrap();
    assert_eq!(w.rx_snp_credit(), 1);
    assert_eq!(w.take_rx_snp_credit_returns(), 1);
}

#[test]
fn dvm_two_part_join_and_completion_exactly_once() {
    let mut w = up(8);
    // Part 1 first: one identity allocated, its credit
    // returned on acceptance, the part presented on the DVM
    // seam for the DUT join.
    let req = w
        .rx_snp(dvm_words(HOME, 200, DVM_OP_SYNC, 1, 7, 0x4008))
        .unwrap();
    assert!(req.dvm_valid);
    assert_eq!(req.dvm.op, DVM_OP_SYNC);
    assert_eq!(req.dvm.part, 1);
    assert_eq!(req.dvm.tid, 7);
    assert_eq!(req.dvm.addr, 0x4008);
    assert_eq!(req.snoop_id, req.dvm.dvm_id);
    assert_eq!(req.line_addr, 0x4008);
    assert_ne!(req.dvm.dvm_id, 0);
    assert_ne!(req.dvm.dvm_id, 0xFFFF);
    let id = req.dvm.dvm_id;
    assert_eq!(w.live_dvms(), 1);
    assert_eq!(w.rx_snp_credit(), 8);
    assert_eq!(w.take_rx_snp_credit_returns(), 1);
    assert_eq!(w.dvm_accepted, 1);

    // Completion before both parts refuses counted and
    // retains the identity; no TX flit is queued.
    assert_eq!(
        w.on_dvm_resp(WireDvmResp {
            dvm_id: id,
            op: DVM_OP_SYNC
        }),
        Err(WireError::ProtocolError)
    );
    assert_eq!(w.live_dvms(), 1);
    assert_eq!(w.tx_rsp_pending(), 0);
    assert_eq!(w.dvm_refused, 1);

    // Part 0 joins the same identity; deactivation is
    // refused while it is live.
    let req = w
        .rx_snp(dvm_words(HOME, 200, DVM_OP_SYNC, 0, 7, 0x4008))
        .unwrap();
    assert!(req.dvm_valid);
    assert_eq!(req.dvm.dvm_id, id);
    assert_eq!(req.dvm.part, 0);
    assert_eq!(w.live_dvms(), 1);
    assert_eq!(w.rx_snp_credit(), 7, "joining part credit held");
    assert_eq!(w.dvm_accepted, 2);
    // Deactivation with a live DVM identity enters
    // Deactivating (link slice): a new DVM part is refused
    // LinkDeactivating like any new RXSNP, with its arrival
    // credit returned, and the accepted identity drains.
    w.deactivate().unwrap();
    assert_eq!(w.link_state(), LinkState::Deactivating);
    assert_eq!(
        w.rx_snp(dvm_words(HOME, 201, DVM_OP_SYNC, 0, 7, 0x4008)),
        Err(WireError::LinkDeactivating)
    );
    assert_eq!(w.deactivating_refused, 1);
    assert_eq!(w.live_dvms(), 1);

    // An operation-mismatched completion refuses counted and
    // retains the identity.
    assert_eq!(
        w.on_dvm_resp(WireDvmResp { dvm_id: id, op: 0 }),
        Err(WireError::ProtocolError)
    );
    assert_eq!(w.live_dvms(), 1);
    assert_eq!(w.dvm_refused, 2);

    // The participant completion queues exactly one SnpResp
    // Resp=I to the source, frees the identity and returns
    // the held joining-part credit exactly once.
    w.on_dvm_resp(WireDvmResp {
        dvm_id: id,
        op: DVM_OP_SYNC,
    })
    .unwrap();
    assert_eq!(w.live_dvms(), 0);
    assert_eq!(w.dvm_completed, 1);
    assert_eq!(w.rx_snp_credit(), 8);
    // Two owed returns: the Deactivating refusal and the
    // held joining-part credit.
    assert_eq!(w.take_rx_snp_credit_returns(), 2);
    let rsp = RspFlit::decode(w.pop_tx_rsp().expect("dvm snp resp")).unwrap();
    assert_eq!(rsp.op, ChiRspOp::SnpResp);
    assert_eq!(rsp.op.opcode(), 0x1);
    assert_eq!(
        (rsp.tgt_node, rsp.src_node, rsp.txn_id, rsp.resp),
        (HOME, LOCAL, 200, 0b000),
        "SnpResp Resp=I to the DVM source"
    );
    assert_eq!(rsp.resp_err, RespErr::Ok);
    assert_eq!(rsp.dbid, 0);
    assert!(w.pop_tx_rsp().is_none(), "exactly one completion flit");
    // The drained DVM identity was the last obligation:
    // deactivation completed exactly once.
    assert_eq!(w.link_state(), LinkState::Down);
    assert_eq!(w.link_deactivations_completed, 1);

    // Duplicate and unknown completions refuse counted and
    // queue nothing.
    assert_eq!(
        w.on_dvm_resp(WireDvmResp {
            dvm_id: id,
            op: DVM_OP_SYNC
        }),
        Err(WireError::UnknownDvmResp)
    );
    assert_eq!(
        w.on_dvm_resp(WireDvmResp {
            dvm_id: 999,
            op: DVM_OP_SYNC
        }),
        Err(WireError::UnknownDvmResp)
    );
    assert_eq!(w.dvm_refused, 4);
    assert_eq!(w.tx_rsp_pending(), 0);
    assert_eq!(w.take_rx_snp_credit_returns(), 0);
    w.deactivate().unwrap();
}

#[test]
fn dvm_duplicate_mismatch_slot_limit_and_identity_space() {
    let mut w = up(8);
    let req = w.rx_snp(dvm_words(HOME, 10, 0, 0, 1, 0x1000)).unwrap();
    let id = req.dvm.dvm_id;
    assert_eq!(w.take_rx_snp_credit_returns(), 1);

    // Duplicate part, then a second part mismatched on
    // address, operation and thread: each refuses counted
    // with its credit returned, the original retained.
    assert_eq!(
        w.rx_snp(dvm_words(HOME, 10, 0, 0, 1, 0x1000)),
        Err(WireError::DuplicateDvm)
    );
    assert_eq!(w.take_rx_snp_credit_returns(), 1);
    assert_eq!(
        w.rx_snp(dvm_words(HOME, 10, 0, 1, 1, 0x2000)),
        Err(WireError::BadFlit)
    );
    assert_eq!(w.take_rx_snp_credit_returns(), 1);
    assert_eq!(
        w.rx_snp(dvm_words(HOME, 10, 1, 1, 1, 0x1000)),
        Err(WireError::BadFlit)
    );
    assert_eq!(w.take_rx_snp_credit_returns(), 1);
    assert_eq!(
        w.rx_snp(dvm_words(HOME, 10, 0, 1, 2, 0x1000)),
        Err(WireError::BadFlit)
    );
    assert_eq!(w.take_rx_snp_credit_returns(), 1);
    assert_eq!(w.dvm_refused, 4);
    assert_eq!(w.live_dvms(), 1);
    assert_eq!(w.rx_snp_credit(), 8);

    // The agreeing second part still joins and completes.
    let req = w.rx_snp(dvm_words(HOME, 10, 0, 1, 1, 0x1000)).unwrap();
    assert_eq!(req.dvm.dvm_id, id);
    w.on_dvm_resp(WireDvmResp { dvm_id: id, op: 0 }).unwrap();
    assert_eq!(w.take_rx_snp_credit_returns(), 1);
    assert!(w.pop_tx_rsp().is_some());

    // Four concurrent identities fill the bound; a fifth
    // refuses counted with its credit returned while a
    // second part of a live identity still joins.
    let mut ids = Vec::new();
    for txn in 20..24u16 {
        let req = w
            .rx_snp(dvm_words(HOME, txn, DVM_OP_SYNC, 0, 0, 0))
            .unwrap();
        ids.push(req.dvm.dvm_id);
    }
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), 4, "live dvm ids are unique");
    assert_eq!(w.live_dvms(), WIRE_DVM_SLOTS);
    assert_eq!(w.rx_snp_credit(), 8);
    assert_eq!(w.take_rx_snp_credit_returns(), 4);
    assert_eq!(
        w.rx_snp(dvm_words(HOME, 24, DVM_OP_SYNC, 0, 0, 0)),
        Err(WireError::NoDvmSlot)
    );
    assert_eq!(w.take_rx_snp_credit_returns(), 1);
    assert_eq!(w.live_dvms(), 4);
    let req = w.rx_snp(dvm_words(HOME, 20, DVM_OP_SYNC, 1, 0, 0)).unwrap();
    assert_eq!(req.dvm.dvm_id, ids[0]);
    w.on_dvm_resp(WireDvmResp {
        dvm_id: ids[0],
        op: DVM_OP_SYNC,
    })
    .unwrap();
    assert_eq!(w.take_rx_snp_credit_returns(), 1);
    assert!(w.pop_tx_rsp().is_some());

    // The freed slot admits the fifth identity; all complete.
    let req = w.rx_snp(dvm_words(HOME, 24, DVM_OP_SYNC, 0, 0, 0)).unwrap();
    let id24 = req.dvm.dvm_id;
    assert_eq!(w.take_rx_snp_credit_returns(), 1);
    for (txn, id) in [(21u16, ids[1]), (22, ids[2]), (23, ids[3]), (24, id24)] {
        let req = w
            .rx_snp(dvm_words(HOME, txn, DVM_OP_SYNC, 1, 0, 0))
            .unwrap();
        assert_eq!(req.dvm.dvm_id, id);
        w.on_dvm_resp(WireDvmResp {
            dvm_id: id,
            op: DVM_OP_SYNC,
        })
        .unwrap();
        assert!(w.pop_tx_rsp().is_some());
    }
    assert_eq!(w.live_dvms(), 0);
    assert_eq!(w.rx_snp_credit(), 8);
    assert_eq!(w.take_rx_snp_credit_returns(), 4);

    // The wire identity space is shared with snoops: neither
    // form may reuse the other's live (src, txn) identity.
    let snp = SnpFlit {
        ns: false,
        qos: 0,
        tgt_node: LOCAL,
        src_node: HOME,
        txn_id: 30,
        opcode: SnoopOp::Query.opcode(false).unwrap(),
        addr: 0x3000,
        ret_to_src: false,
        fwd_node: 0,
        fwd_txn: 0,
        do_not_go_to_sd: false,
    }
    .encode()
    .unwrap();
    let req = w.rx_snp(snp).unwrap();
    assert!(!req.dvm_valid);
    assert_eq!(
        w.rx_snp(dvm_words(HOME, 30, DVM_OP_SYNC, 0, 0, 0)),
        Err(WireError::DuplicateDvm)
    );
    assert_eq!(w.take_rx_snp_credit_returns(), 1);
    w.on_snoop_resp(snoop_resp(req.snoop_id)).unwrap();
    assert!(w.pop_tx_rsp().is_some());
    assert_eq!(w.take_rx_snp_credit_returns(), 1);

    let req = w.rx_snp(dvm_words(HOME, 31, DVM_OP_SYNC, 0, 0, 0)).unwrap();
    let id31 = req.dvm.dvm_id;
    let mut snp31 = SnpFlit::decode(snp).unwrap();
    snp31.txn_id = 31;
    assert_eq!(
        w.rx_snp(snp31.encode().unwrap()),
        Err(WireError::DuplicateSnoop)
    );
    // First-part acceptance pulse + duplicate refusal pulse.
    assert_eq!(w.take_rx_snp_credit_returns(), 2);
    w.rx_snp(dvm_words(HOME, 31, DVM_OP_SYNC, 1, 0, 0)).unwrap();
    w.on_dvm_resp(WireDvmResp {
        dvm_id: id31,
        op: DVM_OP_SYNC,
    })
    .unwrap();
    assert_eq!(w.live_dvms(), 0);
    assert_eq!(w.live_snoops(), 0);
    assert_eq!(w.take_rx_snp_credit_returns(), 1);
    assert_eq!(w.rx_snp_credit(), 8);
}

#[test]
fn dvm_completion_tx_queue_full_retains_for_retry() {
    let mut w = up(8);
    // Fill the TXRSP queue with snoop completions.
    for i in 0..WIRE_TX_RSP_DEPTH as u16 {
        let snp = SnpFlit {
            ns: false,
            qos: 0,
            tgt_node: LOCAL,
            src_node: HOME,
            txn_id: i,
            opcode: SnoopOp::Query.opcode(false).unwrap(),
            addr: 0x1000 + (i as u64) * 64,
            ret_to_src: false,
            fwd_node: 0,
            fwd_txn: 0,
            do_not_go_to_sd: false,
        }
        .encode()
        .unwrap();
        let req = w.rx_snp(snp).unwrap();
        w.on_snoop_resp(snoop_resp(req.snoop_id)).unwrap();
    }
    assert_eq!(w.tx_rsp_pending(), WIRE_TX_RSP_DEPTH);
    let _ = w.take_rx_snp_credit_returns();

    // The DVM completion backpressures: identity and the
    // held credit retained, not counted as a refusal.
    let req = w
        .rx_snp(dvm_words(HOME, 100, DVM_OP_SYNC, 0, 0, 0))
        .unwrap();
    let id = req.dvm.dvm_id;
    w.rx_snp(dvm_words(HOME, 100, DVM_OP_SYNC, 1, 0, 0))
        .unwrap();
    assert_eq!(w.take_rx_snp_credit_returns(), 1, "first part pulse");
    assert_eq!(
        w.on_dvm_resp(WireDvmResp {
            dvm_id: id,
            op: DVM_OP_SYNC
        }),
        Err(WireError::TxQueueFull)
    );
    assert_eq!(w.live_dvms(), 1);
    assert_eq!(w.dvm_completed, 0);
    assert_eq!(w.dvm_refused, 0);
    assert_eq!(w.take_rx_snp_credit_returns(), 0);

    // One queue slot drains; the same completion retries and
    // lands exactly once, behind the queued snoop responses.
    assert!(w.pop_tx_rsp().is_some());
    w.on_dvm_resp(WireDvmResp {
        dvm_id: id,
        op: DVM_OP_SYNC,
    })
    .unwrap();
    assert_eq!(w.live_dvms(), 0);
    assert_eq!(w.take_rx_snp_credit_returns(), 1);
    assert_eq!(w.tx_rsp_pending(), WIRE_TX_RSP_DEPTH);

    let mut txns = Vec::new();
    while w.tx_rsp_pending() > 0 {
        match w.pop_tx_rsp() {
            Some(word) => txns.push(RspFlit::decode(word).unwrap().txn_id),
            None => {
                // TXRSP credit exhausted: the peer returns one.
                w.rx_rsp(RspFlit::lcrd_return(HOME, LOCAL).encode().unwrap())
                    .unwrap();
            }
        }
    }
    assert_eq!(txns.len(), WIRE_TX_RSP_DEPTH);
    assert_eq!(*txns.last().unwrap(), 100, "DVM completion queued last");
    assert_eq!(txns[..15], (1..16u16).collect::<Vec<_>>()[..]);
}

#[test]
fn composed_o3_cpu_dvm_flit_end_to_end() {
    let handle = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            let mut sim = Sim::new();
            sim.set_sched_seed(19);
            let cpu: O3Cpu<1, 32, 16, 16> = O3Cpu::build(&mut sim, "cpu", 1, false);
            let mut ram_init = ChiHomeMemCL::construct();
            ram_init.local_node = LOCAL;
            ram_init.home_node = HOME;
            ram_init.cap = 8;
            // addi x1,10; addi x2,x1,32; addi x3,0x200; sd x2,0(x3)
            let prog: [u32; 4] = [0x00a0_0093, 0x0200_8113, 0x2000_0193, 0x0021_b023];
            for (idx, &word) in prog.iter().enumerate() {
                ram_init.write_word(0x1000 + (idx as u64) * 4, word);
            }
            for idx in prog.len()..64 {
                ram_init.write_word(0x1000 + (idx as u64) * 4, 0x0000_0013);
            }
            let ram = sim.add_named("ram", ram_init);
            bind_chi_home(&cpu.snoop_port, &ram);

            let mut snp_in: Caller<[u64; 2], ()> = Caller::unbound();
            bind(&mut snp_in, &cpu.snoop_port, SnoopPortCL::rx_snp_in_ref());
            sim.declare_external(&snp_in);
            let mut set_pc: Caller<(usize, u64), ()> = Caller::unbound();
            bind(
                &mut set_pc,
                &cpu.core.frontend.bac,
                BACV2::<1>::set_pc_ref(),
            );
            sim.declare_external(&set_pc);
            sim.elaborate().expect("elaborate composed cpu dvm flit");

            let snp_rsps = |ram: &ratchet::CompHandle<ChiHomeMemCL>| {
                let home = ram.borrow();
                home.rsp_log[..home.rsp_len]
                    .iter()
                    .filter_map(|w| RspFlit::decode(*w).ok())
                    .filter(|f| f.op == ChiRspOp::SnpResp)
                    .collect::<Vec<_>>()
            };
            let send = |sim: &mut Sim, words: [u64; 2]| {
                let s = snp_in.clone();
                sim.tick_with(|| s.call(words));
                for _ in 0..5 {
                    sim.tick();
                }
            };

            let sp = set_pc.clone();
            sim.tick_with(|| sp.call((0, 0x1000)));
            for _ in 0..160 {
                sim.tick();
            }
            assert!(cpu.core.control.commit.borrow().state_committed_inst_count[0] >= 4);
            assert!(cpu.snoop_port.borrow().state_wire.link_up());

            let pulses0 = ram.borrow().credit_snp_pulses;
            let errors0 = cpu.snoop_port.borrow().state_wire_error_count;

            // DVM branch-predictor invalidate, part 0 only:
            // the identity is live at the wire, the part is
            // queued into PL2, and no participant runs and no
            // completion leaves before part 1.
            send(&mut sim, dvm_words(HOME, 200, DVM_OP_BP_INV, 0, 0, 0));
            for _ in 0..100 {
                if cpu.snoop_port.borrow().state_wire.live_dvms() == 1 {
                    break;
                }
                sim.tick();
            }
            assert_eq!(cpu.snoop_port.borrow().state_wire.live_dvms(), 1);
            for _ in 0..20 {
                sim.tick();
            }
            assert!(
                snp_rsps(&ram).iter().all(|f| f.txn_id != 200),
                "no completion after one part"
            );
            assert_eq!(cpu.dvm_participant.borrow().state_bp_dvm_fwd, 0);
            assert_eq!(cpu.dvm_participant.borrow().state_dvm_resp_count, 0);
            assert_eq!(cpu.snoop_port.borrow().state_dvm_part_count, 1);
            assert_eq!(cpu.snoop_port.borrow().state_dvm_overflow, 0);

            // A duplicate part 0 refuses counted, returns its
            // credit and queues no completion.
            send(&mut sim, dvm_words(HOME, 200, DVM_OP_BP_INV, 0, 0, 0));
            for _ in 0..100 {
                if cpu.snoop_port.borrow().state_wire_error_count == errors0 + 1 {
                    break;
                }
                sim.tick();
            }
            assert_eq!(cpu.snoop_port.borrow().state_wire_error_count, errors0 + 1);
            for _ in 0..20 {
                sim.tick();
            }
            assert_eq!(
                ram.borrow().credit_snp_pulses,
                pulses0 + 2,
                "first-part acceptance + duplicate refusal"
            );
            assert!(snp_rsps(&ram).iter().all(|f| f.txn_id != 200));

            // Part 1 joins in PL2, the real BTB participant
            // runs, and exactly one SnpResp Resp=I completes
            // the identity, returning the held credit.
            send(&mut sim, dvm_words(HOME, 200, DVM_OP_BP_INV, 1, 0, 0));
            for _ in 0..600 {
                if snp_rsps(&ram).iter().any(|f| f.txn_id == 200) {
                    break;
                }
                sim.tick();
            }
            let rsps: Vec<_> = snp_rsps(&ram)
                .into_iter()
                .filter(|f| f.txn_id == 200)
                .collect();
            assert_eq!(rsps.len(), 1, "exactly one DVM completion");
            assert_eq!(
                (rsps[0].tgt_node, rsps[0].src_node, rsps[0].resp),
                (HOME, LOCAL, 0b000)
            );
            for _ in 0..100 {
                if cpu.dvm_participant.borrow().state_dvm_resp_count == 1
                    && cpu.dvm_participant.borrow().state_bp_dvm_fwd >= 1
                {
                    break;
                }
                sim.tick();
            }
            {
                let dp = cpu.dvm_participant.borrow();
                assert_eq!(dp.state_dvm_resp_count, 1);
                assert_eq!(dp.state_last_dvm_op, DVM_OP_BP_INV);
                assert_ne!(dp.state_last_dvm_id, 0);
                assert_ne!(dp.state_last_dvm_id, 0xFFFF);
                assert!(dp.state_bp_dvm_fwd >= 1, "real BTB participant ran");
                let port = cpu.snoop_port.borrow();
                assert_eq!(port.state_dvm_resp_count, 1);
                assert_eq!(port.state_last_dvm_id, dp.state_last_dvm_id);
                assert_eq!(port.state_dvm_part_count, 2);
                assert_eq!(port.state_wire.live_dvms(), 0);
                assert_eq!(port.state_dvm_overflow, 0);
            }
            for _ in 0..20 {
                sim.tick();
            }
            assert_eq!(
                ram.borrow().credit_snp_pulses,
                pulses0 + 3,
                "first part + duplicate refusal + completion"
            );

            // A second DVM (Sync) reuses the freed identity
            // space and completes the same way.
            send(&mut sim, dvm_words(HOME, 201, DVM_OP_SYNC, 0, 0, 0));
            send(&mut sim, dvm_words(HOME, 201, DVM_OP_SYNC, 1, 0, 0));
            for _ in 0..600 {
                if snp_rsps(&ram).iter().any(|f| f.txn_id == 201) {
                    break;
                }
                sim.tick();
            }
            assert_eq!(snp_rsps(&ram).iter().filter(|f| f.txn_id == 201).count(), 1);
            for _ in 0..100 {
                if cpu.dvm_participant.borrow().state_dvm_resp_count == 2 {
                    break;
                }
                sim.tick();
            }
            assert_eq!(cpu.dvm_participant.borrow().state_dvm_resp_count, 2);
            assert_eq!(cpu.dvm_participant.borrow().state_last_dvm_op, DVM_OP_SYNC);
            for _ in 0..20 {
                sim.tick();
            }
            assert_eq!(ram.borrow().credit_snp_pulses, pulses0 + 5);
            assert_eq!(cpu.snoop_port.borrow().state_wire.live_dvms(), 0);
        })
        .expect("spawn composed dvm flit test thread");
    handle.join().expect("composed dvm flit test panicked");
}
