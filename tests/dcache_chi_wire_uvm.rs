//! UVM-style verification of CHI flit wire integration into
//! the PL2 DUT (slice A): RXSNP decode, TXRSP/TXDAT encode and
//! link credits (PL2 spec 5.1-5.3).
//!
//! Two levels, one scoreboard discipline: adapter-directed
//! scenarios drive `ChiSnoopWire` as the peer HN would (flit
//! words in, flit words out, credit pulses counted), and a
//! composed-CPU scenario drives the same wire through
//! `SnoopPortCL` into the real PL2/L1D hierarchy, checking
//! departure, data, Resp encoding and credit backpressure on
//! the wire. Expected opcode/Resp/DataID values are CHI-E.b
//! literals, never recomputed through the encoder under test.

use nova::cl::bac_v2::BACV2;
use nova::cl::o3_cpu::{ChiWireSinkCL, O3Cpu, SnoopPortCL};
use nova::cl::params::{DCACHE_READ_PORTS, L2_HIT_LAT};
use nova::cl::pl2_cache::PL2CacheCL;
use nova::cl::pl2_chi::{CohState, SnoopOp, TxChannel};
use nova::cl::pl2_flit::*;
use nova::cl::types::{CacheLineBytes, PL2MemReq, PL2MemResp, CACHE_LINE_ZERO, PL2_MEM_RESP_EMPTY};
use nova::tb::chi_home::{bind_chi_home, ChiHomeMemCL};
use ratchet::{bind, cl_component, cl_impl, Caller, Pending, PendingBatch, Sim};
use std::collections::BTreeSet;

const LOCAL: u16 = 3;
const HOME: u16 = 64;
const FWD: u16 = 9;

fn snp(op: SnoopOp, fwd: bool, addr: u64, txn: u16, ret: bool) -> [u64; 2] {
    SnpFlit {
        ns: false,
        qos: 0,
        tgt_node: LOCAL,
        src_node: HOME,
        txn_id: txn,
        opcode: op.opcode(fwd).expect("fwd form exists"),
        addr,
        ret_to_src: ret,
        fwd_node: if fwd { FWD } else { 0 },
        fwd_txn: if fwd { 55 } else { 0 },
        do_not_go_to_sd: false,
    }
    .encode()
    .unwrap()
}

fn resp(id: u16, data: Option<u8>, fin: CohState, dirty: bool) -> WireSnoopResp {
    WireSnoopResp {
        snoop_id: id,
        data_valid: data.is_some(),
        line_data: [data.unwrap_or(0); 64],
        final_state: fin,
        dirty_transfer: dirty,
    }
}

fn up(cap: u8) -> ChiSnoopWire {
    let mut w = ChiSnoopWire::new(LOCAL, HOME, cap);
    w.activate().unwrap();
    w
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
fn wire_snoop_resp_and_data_encode() {
    let mut cov = Cov(BTreeSet::new());
    let mut w = up(8);

    // Unique hit, dirty: two SnpRespData beats to the home,
    // Resp = I + PassDirty (0b100), DataID 0b00/0b10, BE all.
    let req = w
        .rx_snp(snp(SnoopOp::Unique, false, 0x2000, 100, true))
        .unwrap();
    assert_eq!(req.op, SnoopOp::Unique);
    assert_eq!(req.line_addr, 0x2000);
    assert!(req.ret_to_src);
    w.on_snoop_resp(resp(req.snoop_id, Some(0xAB), CohState::Invalid, true))
        .unwrap();
    assert_eq!(
        w.take_rx_snp_credit_returns(),
        1,
        "slot free returns credit"
    );
    let b0 = DatFlit::decode(w.pop_tx_dat().expect("beat0")).unwrap();
    assert_eq!(b0.op, ChiDatOp::SnpRespData);
    assert_eq!(b0.op.opcode(), 0x1);
    assert_eq!((b0.tgt_node, b0.src_node, b0.txn_id), (HOME, LOCAL, 100));
    assert_eq!(b0.resp, 0b100);
    assert_eq!(b0.data_id, 0b00);
    assert_eq!(b0.be, u32::MAX);
    assert_eq!(b0.data, [0xABAB_ABAB_ABAB_ABAB; 4]);
    let b1 = DatFlit::decode(w.pop_tx_dat().expect("beat1")).unwrap();
    assert_eq!(b1.data_id, 0b10);
    assert_eq!(b1.data, [0xABAB_ABAB_ABAB_ABAB; 4]);
    assert!(w.pop_tx_dat().is_none());
    assert!(w.pop_tx_rsp().is_none(), "data response carries no RSP");
    cov.hit("snp_resp_data_dirty");

    // Query miss: SnpResp, Resp = I, no data channel traffic.
    let req = w
        .rx_snp(snp(SnoopOp::Query, false, 0x3000, 101, false))
        .unwrap();
    w.on_snoop_resp(resp(req.snoop_id, None, CohState::Invalid, false))
        .unwrap();
    let r = RspFlit::decode(w.pop_tx_rsp().expect("snp resp")).unwrap();
    assert_eq!(r.op, ChiRspOp::SnpResp);
    assert_eq!(r.op.opcode(), 0x1);
    assert_eq!(
        (r.tgt_node, r.src_node, r.txn_id, r.resp),
        (HOME, LOCAL, 101, 0b000)
    );
    assert!(w.pop_tx_dat().is_none());
    cov.hit("snp_resp_query_miss");

    // Shared downgrade retaining SD: data beats, Resp = SD.
    let req = w
        .rx_snp(snp(SnoopOp::Shared, false, 0x2000, 102, true))
        .unwrap();
    w.on_snoop_resp(resp(req.snoop_id, Some(0x11), CohState::SharedDirty, false))
        .unwrap();
    let b = DatFlit::decode(w.pop_tx_dat().unwrap()).unwrap();
    assert_eq!(b.resp, 0b011, "retained SharedDirty");
    let _ = w.pop_tx_dat().unwrap();
    cov.hit("snp_resp_data_sd");

    // NotSharedDirty: retained SC with dirty passing, 0b101.
    let req = w
        .rx_snp(snp(SnoopOp::NotSharedDirty, false, 0x2000, 103, true))
        .unwrap();
    w.on_snoop_resp(resp(req.snoop_id, Some(0x22), CohState::SharedClean, true))
        .unwrap();
    let b = DatFlit::decode(w.pop_tx_dat().unwrap()).unwrap();
    assert_eq!(b.resp, 0b101, "SC + PassDirty");
    let _ = w.pop_tx_dat().unwrap();
    cov.hit("snp_resp_data_pass_dirty");

    // RetToSrc=0 Unique, clean: data suppressed to SnpResp.
    let req = w
        .rx_snp(snp(SnoopOp::Unique, false, 0x2000, 104, false))
        .unwrap();
    assert!(!req.ret_to_src);
    w.on_snoop_resp(resp(req.snoop_id, Some(0x33), CohState::Invalid, false))
        .unwrap();
    assert!(w.pop_tx_dat().is_none(), "clean data suppressed");
    let r = RspFlit::decode(w.pop_tx_rsp().unwrap()).unwrap();
    assert_eq!((r.op, r.resp), (ChiRspOp::SnpResp, 0b000));
    assert_eq!(w.data_suppressed, 1);
    cov.hit("ret_to_src_suppress");

    // RetToSrc=0 Unique, dirty: dirty data always transfers.
    let req = w
        .rx_snp(snp(SnoopOp::Unique, false, 0x2000, 105, false))
        .unwrap();
    w.on_snoop_resp(resp(req.snoop_id, Some(0x44), CohState::Invalid, true))
        .unwrap();
    let b = DatFlit::decode(w.pop_tx_dat().expect("dirty beats")).unwrap();
    assert_eq!(b.resp, 0b100);
    let _ = w.pop_tx_dat().unwrap();
    cov.hit("ret_to_src_dirty_transfers");

    cov.close(&[
        "snp_resp_data_dirty",
        "snp_resp_query_miss",
        "snp_resp_data_sd",
        "snp_resp_data_pass_dirty",
        "ret_to_src_suppress",
        "ret_to_src_dirty_transfers",
    ]);
}

#[test]
fn wire_forward_variants() {
    let mut cov = Cov(BTreeSet::new());
    let mut w = up(8);

    // SnpUniqueFwd with data: SnpRespDataFwded to the forward
    // target (its node/txn), SnpRespFwded to the home. The DUT
    // seam saw ret_to_src forced (data obligation identical).
    let req = w
        .rx_snp(snp(SnoopOp::Unique, true, 0x2000, 200, false))
        .unwrap();
    assert!(req.ret_to_src, "forward presents data obligation to DUT");
    w.on_snoop_resp(resp(req.snoop_id, Some(0x55), CohState::Invalid, true))
        .unwrap();
    let b = DatFlit::decode(w.pop_tx_dat().unwrap()).unwrap();
    assert_eq!(b.op, ChiDatOp::SnpRespDataFwded);
    assert_eq!(b.op.opcode(), 0x6);
    assert_eq!((b.tgt_node, b.txn_id), (FWD, 55));
    assert_eq!(b.resp, 0b100);
    let _ = w.pop_tx_dat().unwrap();
    let r = RspFlit::decode(w.pop_tx_rsp().expect("fwded resp")).unwrap();
    assert_eq!(r.op, ChiRspOp::SnpRespFwded);
    assert_eq!(r.op.opcode(), 0x9);
    assert_eq!((r.tgt_node, r.txn_id), (HOME, 200));
    cov.hit("fwd_data");

    // Forward with no data: only SnpRespFwded to the home.
    let req = w
        .rx_snp(snp(SnoopOp::Shared, true, 0x3000, 201, false))
        .unwrap();
    w.on_snoop_resp(resp(req.snoop_id, None, CohState::Invalid, false))
        .unwrap();
    assert!(w.pop_tx_dat().is_none());
    let r = RspFlit::decode(w.pop_tx_rsp().unwrap()).unwrap();
    assert_eq!(r.op, ChiRspOp::SnpRespFwded);
    cov.hit("fwd_no_data");

    cov.close(&["fwd_data", "fwd_no_data"]);
}

#[test]
fn wire_link_credits_gate_both_directions() {
    let mut cov = Cov(BTreeSet::new());
    // Cap 2 on every channel; RXSNP grant bounded by slots.
    let mut w = up(2);
    assert_eq!(w.rx_snp_credit(), 2);

    // Two snoops consume the grant; a third arrival is a peer
    // credit overrun: refused, no slot, no credit returned.
    let a = w
        .rx_snp(snp(SnoopOp::Query, false, 0x1000, 1, false))
        .unwrap();
    let b = w
        .rx_snp(snp(SnoopOp::Query, false, 0x2000, 2, false))
        .unwrap();
    assert_eq!(w.rx_snp_credit(), 0);
    assert_eq!(
        w.rx_snp(snp(SnoopOp::Query, false, 0x3000, 3, false)),
        Err(WireError::RxCreditExhausted)
    );
    assert_eq!(w.live_snoops(), 2);
    assert_eq!(w.take_rx_snp_credit_returns(), 0);
    cov.hit("rx_credit_overrun");

    // Completing one frees its slot and returns one credit;
    // the refused snoop can now arrive.
    w.on_snoop_resp(resp(a.snoop_id, None, CohState::Invalid, false))
        .unwrap();
    assert_eq!(w.take_rx_snp_credit_returns(), 1);
    assert_eq!(w.rx_snp_credit(), 1);
    let c = w
        .rx_snp(snp(SnoopOp::Query, false, 0x3000, 3, false))
        .unwrap();
    cov.hit("rx_credit_return");

    // TXRSP credit exhaustion holds flits queued (cap 2, three
    // responses); an RXRSP LCrdReturn releases exactly one.
    w.on_snoop_resp(resp(b.snoop_id, None, CohState::Invalid, false))
        .unwrap();
    w.on_snoop_resp(resp(c.snoop_id, None, CohState::Invalid, false))
        .unwrap();
    assert_eq!(w.tx_rsp_pending(), 3);
    assert!(w.pop_tx_rsp().is_some());
    assert!(w.pop_tx_rsp().is_some());
    assert_eq!(w.tx_credit(TxChannel::Rsp), 0);
    assert!(w.pop_tx_rsp().is_none(), "held, not dropped");
    assert_eq!(w.tx_rsp_pending(), 1);
    w.rx_rsp(RspFlit::lcrd_return(HOME, LOCAL).encode().unwrap())
        .unwrap();
    assert!(w.pop_tx_rsp().is_some());
    cov.hit("tx_rsp_credit_stall");

    // Channel independence: TXDAT exhausted (cap 2 = one line)
    // does not block TXRSP, and the held beat is not dropped.
    let d = w
        .rx_snp(snp(SnoopOp::Unique, false, 0x4000, 4, true))
        .unwrap();
    w.on_snoop_resp(resp(d.snoop_id, Some(0x66), CohState::Invalid, false))
        .unwrap();
    assert!(w.pop_tx_dat().is_some());
    assert!(w.pop_tx_dat().is_some());
    let e = w
        .rx_snp(snp(SnoopOp::Unique, false, 0x5000, 5, true))
        .unwrap();
    w.on_snoop_resp(resp(e.snoop_id, Some(0x77), CohState::Invalid, false))
        .unwrap();
    assert!(w.pop_tx_dat().is_none(), "TXDAT credit exhausted");
    let f = w
        .rx_snp(snp(SnoopOp::Query, false, 0x6000, 6, false))
        .unwrap();
    w.on_snoop_resp(resp(f.snoop_id, None, CohState::Invalid, false))
        .unwrap();
    // TXRSP had one credit left after the LCrdReturn cycle
    // above spent it; grant one and prove RSP flows while DAT
    // is still stalled.
    w.rx_rsp(RspFlit::lcrd_return(HOME, LOCAL).encode().unwrap())
        .unwrap();
    assert!(w.pop_tx_rsp().is_some(), "RSP flows while DAT stalled");
    assert!(w.pop_tx_dat().is_none());
    w.rx_dat(DatFlit::lcrd_return(HOME, LOCAL).encode().unwrap())
        .unwrap();
    let beat = DatFlit::decode(w.pop_tx_dat().expect("held beat")).unwrap();
    assert_eq!(beat.txn_id, 5);
    assert_eq!(beat.data_id, 0b00);
    cov.hit("channel_independence");

    // Surplus LCrdReturns clamp at the cap: no manufactured
    // capacity.
    for _ in 0..5 {
        w.rx_dat(DatFlit::lcrd_return(HOME, LOCAL).encode().unwrap())
            .unwrap();
    }
    assert_eq!(w.tx_credit(TxChannel::Dat), 2);
    cov.hit("credit_clamp");

    // Transaction forms with no live owner are refused
    // loudly, never dropped silently.
    let comp = RspFlit {
        op: ChiRspOp::Comp,
        ..RspFlit::lcrd_return(HOME, LOCAL)
    };
    assert_eq!(w.rx_rsp(comp.encode().unwrap()), Err(WireError::UnknownTxn));
    let comp_data = DatFlit {
        op: ChiDatOp::CompData,
        ..DatFlit::lcrd_return(HOME, LOCAL)
    };
    assert_eq!(
        w.rx_dat(comp_data.encode().unwrap()),
        Err(WireError::UnknownTxn)
    );
    cov.hit("unexpected_rx_refused");

    cov.close(&[
        "rx_credit_overrun",
        "rx_credit_return",
        "tx_rsp_credit_stall",
        "channel_independence",
        "credit_clamp",
        "unexpected_rx_refused",
    ]);
}

#[test]
fn wire_refusals_and_link_state() {
    let mut cov = Cov(BTreeSet::new());
    let mut w = ChiSnoopWire::new(LOCAL, HOME, 4);

    // Down link accepts no traffic and consumes no credit.
    assert_eq!(
        w.rx_snp(snp(SnoopOp::Query, false, 0x1000, 1, false)),
        Err(WireError::LinkDown)
    );
    assert_eq!(w.rx_snp_credit(), 4);
    assert_eq!(w.take_rx_snp_credit_returns(), 0);
    cov.hit("link_down");

    w.activate().unwrap();
    // Wrong target, unaligned address, unknown opcode, a
    // malformed DVM part (reserved fwd_node nonzero; DVM
    // routing itself is dcache_dvm_flit_uvm) and an RXSNP
    // LCrdReturn are each refused with the arrival credit
    // returned.
    let mut wrong = SnpFlit::decode(snp(SnoopOp::Query, false, 0x1000, 1, false)).unwrap();
    wrong.tgt_node = 9;
    assert_eq!(
        w.rx_snp(wrong.encode().unwrap()),
        Err(WireError::WrongTarget)
    );
    assert_eq!(
        w.rx_snp(snp(SnoopOp::Query, false, 0x1008, 1, false)),
        Err(WireError::BadFlit)
    );
    let mut bad_op = SnpFlit::lcrd_return(HOME, LOCAL);
    bad_op.opcode = 0x0E;
    assert_eq!(w.rx_snp(bad_op.encode().unwrap()), Err(WireError::BadFlit));
    let mut dvm = SnpFlit::lcrd_return(HOME, LOCAL);
    dvm.opcode = SNP_OP_DVM;
    dvm.fwd_node = 1;
    assert_eq!(w.rx_snp(dvm.encode().unwrap()), Err(WireError::BadFlit));
    assert_eq!(w.dvm_refused, 1);
    assert_eq!(
        w.rx_snp(SnpFlit::lcrd_return(HOME, LOCAL).encode().unwrap()),
        Err(WireError::UnexpectedLcrdReturn)
    );
    assert_eq!(w.live_snoops(), 0);
    assert_eq!(w.rx_snp_credit(), 4, "every refusal returned its credit");
    assert_eq!(w.take_rx_snp_credit_returns(), 5);
    cov.hit("refusals_return_credit");

    // Duplicate live wire identity refused; original retained
    // and completes normally.
    let a = w
        .rx_snp(snp(SnoopOp::Unique, false, 0x2000, 7, true))
        .unwrap();
    assert_eq!(
        w.rx_snp(snp(SnoopOp::Query, false, 0x3000, 7, false)),
        Err(WireError::DuplicateSnoop)
    );
    assert_eq!(w.live_snoops(), 1);
    // Deactivation with a live snoop enters Deactivating and
    // drains; a duplicate request is already-in-progress.
    w.deactivate().unwrap();
    assert_eq!(w.link_state(), LinkState::Deactivating);
    assert_eq!(w.deactivate(), Err(WireError::LinkBusy));
    cov.hit("duplicate_and_busy");
    w.on_snoop_resp(resp(a.snoop_id, None, CohState::Invalid, false))
        .unwrap();
    // Unknown completion identity refused.
    assert_eq!(
        w.on_snoop_resp(resp(999, None, CohState::Invalid, false)),
        Err(WireError::UnknownSnoopResp)
    );
    // Queued TX and the owed credit return hold the drain;
    // completion lands at Down once both flush.
    assert_eq!(w.link_state(), LinkState::Deactivating);
    assert!(w.pop_tx_rsp().is_some());
    assert_eq!(w.link_state(), LinkState::Deactivating);
    assert!(w.take_rx_snp_credit_returns() > 0);
    assert_eq!(w.link_state(), LinkState::Down);
    w.deactivate().unwrap();
    assert!(!w.link_up());
    cov.hit("deactivate_idle");

    // Configure only while down and idle.
    w.configure(5, HOME, 2).unwrap();
    assert_eq!(w.local_node(), 5);
    w.activate().unwrap();
    assert_eq!(w.configure(6, HOME, 2), Err(WireError::LinkBusy));
    cov.hit("configure_gate");

    cov.close(&[
        "link_down",
        "refusals_return_credit",
        "duplicate_and_busy",
        "deactivate_idle",
        "configure_gate",
    ]);
}

#[test]
fn wire_tx_queue_full_is_all_or_nothing() {
    let mut w = up(8);
    // Fill the TXRSP queue (16) without draining; each snoop
    // completes and frees its slot/credit in turn.
    for i in 0..16u16 {
        let req = w
            .rx_snp(snp(
                SnoopOp::Query,
                false,
                0x1000 + (i as u64) * 64,
                i,
                false,
            ))
            .unwrap();
        w.on_snoop_resp(resp(req.snoop_id, None, CohState::Invalid, false))
            .unwrap();
        let _ = w.take_rx_snp_credit_returns();
    }
    assert_eq!(w.tx_rsp_pending(), WIRE_TX_RSP_DEPTH);
    let req = w
        .rx_snp(snp(SnoopOp::Query, false, 0x8000, 99, false))
        .unwrap();
    assert_eq!(
        w.on_snoop_resp(resp(req.snoop_id, None, CohState::Invalid, false)),
        Err(WireError::TxQueueFull)
    );
    assert!(w.owns_snoop(req.snoop_id), "slot retained for retry");
    assert!(w.pop_tx_rsp().is_some());
    w.on_snoop_resp(resp(req.snoop_id, None, CohState::Invalid, false))
        .unwrap();
    assert!(!w.owns_snoop(req.snoop_id));
}

// ------------------------------------------------ composed CPU wire path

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
wire_sink!(TxRspSink, u64, 0);
wire_sink!(TxDatSink, [u64; 6], [0; 6]);
wire_sink!(CreditSink, u8, 0);

#[test]
fn composed_cpu_chi_wire_snoop_credits_and_departure() {
    let handle = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            type Pl2T = PL2CacheCL<32, 4, 8, 8, 4, 2, 8, DCACHE_READ_PORTS, L2_HIT_LAT, 32, 2, 4, 4, 2, 2>;
            let mut sim = Sim::new();
            sim.set_sched_seed(42);
            let cpu: O3Cpu<1, 32, 16, 16> = O3Cpu::build(&mut sim, "cpu", 1, false);
            // CHI home on the sole external wire, cap 1 so
            // every channel credit pool is one deep and
            // backpressure is observable; TXDAT credit returns
            // held for the manual LCrdReturn below. Demand
            // fills cross TXREQ from the first cycle.
            let mut ram_init = ChiHomeMemCL::construct();
            ram_init.local_node = LOCAL;
            ram_init.home_node = HOME;
            ram_init.cap = 1;
            ram_init.hold_tx_dat_credit = true;
            // lui x3,2 (0x2000); ld x4,0(x3); jal x0,0
            ram_init.write_word(0x1000, 0x0000_21b7);
            ram_init.write_word(0x1004, 0x0001_8203);
            ram_init.write_word(0x1008, 0x0000_006f);
            for i in 3..32 {
                ram_init.write_word(0x1000 + i * 4, 0x0000_0013);
            }
            ram_init.write_u64(0x2000, 42);
            let ram = sim.add_named("ram", ram_init);
            bind_chi_home(&cpu.snoop_port, &ram);
            let _ = &cpu.chi_wire_sink;
            let _ = ChiWireSinkCL::construct;

            macro_rules! ext {
                ($ty:ty, $callee:expr) => {{
                    let mut caller = Caller::<$ty, ()>::unbound();
                    bind(&mut caller, &cpu.snoop_port, $callee);
                    sim.declare_external(&caller);
                    caller
                }};
            }
            let link_in = {
                let mut caller = Caller::<bool, ()>::unbound();
                bind(&mut caller, &ram, ChiHomeMemCL::manual_link_in_ref());
                sim.declare_external(&caller);
                caller
            };
            let snp_in = ext!([u64; 2], SnoopPortCL::rx_snp_in_ref());
            let dat_in = {
                let mut caller = Caller::<[u64; 6], ()>::unbound();
                bind(&mut caller, &ram, ChiHomeMemCL::manual_dat_in_ref());
                sim.declare_external(&caller);
                caller
            };
            let mut set_pc: Caller<(usize, u64), ()> = Caller::unbound();
            bind(
                &mut set_pc,
                &cpu.core.frontend.bac,
                BACV2::<1>::set_pc_ref(),
            );
            sim.declare_external(&set_pc);
            sim.elaborate().expect("elaborate composed cpu wire");

            // Snoop-response beats/responses filtered from the
            // home TX logs (demand traffic shares the wire).
            let snp_beats = |ram: &ratchet::CompHandle<ChiHomeMemCL>| {
                ram.borrow()
                    .dat_flits()
                    .into_iter()
                    .filter(|f| f.op == ChiDatOp::SnpRespData)
                    .collect::<Vec<_>>()
            };
            let snp_rsps = |ram: &ratchet::CompHandle<ChiHomeMemCL>| {
                let home = ram.borrow();
                home.rsp_log[..home.rsp_len]
                    .iter()
                    .filter_map(|w| RspFlit::decode(*w).ok())
                    .filter(|f| f.op == ChiRspOp::SnpResp)
                    .collect::<Vec<_>>()
            };

            let sp = set_pc.clone();
            sim.tick_with(|| sp.call((0, 0x1000)));
            for _ in 0..200 {
                sim.tick();
            }
            assert!(
                cpu.l1d.borrow().peek_line(0x2000).is_some(),
                "D copy resident"
            );

            assert!(cpu.snoop_port.borrow().state_wire.link_up());

            // SnpUnique on the resident clean line: one TXDAT
            // beat escapes, the second holds for credit; the
            // D copy departs and one RXSNP credit returns.
            let s = snp_in.clone();
            let flit = snp(SnoopOp::Unique, false, 0x2000, 100, true);
            sim.tick_with(|| s.call(flit));
            for _ in 0..300 {
                sim.tick();
                if !snp_beats(&ram).is_empty() {
                    break;
                }
            }
            let beats = snp_beats(&ram);
            assert_eq!(beats.len(), 1, "second beat held by TXDAT credit");
            let b0 = beats[0];
            assert_eq!(b0.op, ChiDatOp::SnpRespData);
            assert_eq!((b0.tgt_node, b0.src_node, b0.txn_id), (HOME, LOCAL, 100));
            assert_eq!(b0.resp, 0b000, "clean line: Resp I, no PassDirty");
            assert_eq!(b0.data_id, 0b00);
            assert_eq!(b0.data[0], 42, "freshest line data on the wire");
            assert!(
                cpu.l1d.borrow().peek_line(0x2000).is_none(),
                "D copy departed"
            );
            let pulses: u64 = ram.borrow().credit_snp_pulses;
            assert_eq!(pulses, 1, "one RXSNP credit returned");
            for _ in 0..50 {
                sim.tick();
            }
            assert_eq!(snp_beats(&ram).len(), 1, "beat held, not dropped");

            // Channel independence in the DUT: a Query miss
            // answers on TXRSP while TXDAT is still stalled.
            let s = snp_in.clone();
            let flit = snp(SnoopOp::Query, false, 0x3000, 101, false);
            sim.tick_with(|| s.call(flit));
            for _ in 0..300 {
                sim.tick();
                if !snp_rsps(&ram).is_empty() {
                    break;
                }
            }
            let rsps = snp_rsps(&ram);
            assert_eq!(rsps.len(), 1);
            let r = rsps[0];
            assert_eq!(r.op, ChiRspOp::SnpResp);
            assert_eq!((r.tgt_node, r.txn_id, r.resp), (HOME, 101, 0b000));
            assert_eq!(snp_beats(&ram).len(), 1, "DAT still stalled");

            // RXDAT LCrdReturn releases the held beat.
            let d = dat_in.clone();
            let lcrd = DatFlit::lcrd_return(HOME, LOCAL).encode().unwrap();
            sim.tick_with(|| d.call(lcrd));
            for _ in 0..100 {
                sim.tick();
                if snp_beats(&ram).len() == 2 {
                    break;
                }
            }
            let beats = snp_beats(&ram);
            assert_eq!(beats.len(), 2);
            assert_eq!(beats[1].data_id, 0b10);

            // Wrong-target flit: wire error logged, credit
            // returned, no TX traffic, no DUT snoop.
            let errors_before = cpu.snoop_port.borrow().state_wire_error_count;
            let pulses_before: u64 = ram.borrow().credit_snp_pulses;
            let mut wrong =
                SnpFlit::decode(snp(SnoopOp::Query, false, 0x3000, 102, false)).unwrap();
            wrong.tgt_node = 9;
            let s = snp_in.clone();
            let flit = wrong.encode().unwrap();
            sim.tick_with(|| s.call(flit));
            for _ in 0..50 {
                sim.tick();
            }
            assert_eq!(
                cpu.snoop_port.borrow().state_wire_error_count,
                errors_before + 1
            );
            let pulses: u64 = ram.borrow().credit_snp_pulses;
            assert_eq!(pulses, pulses_before + 1, "refusal returns credit");
            assert_eq!(snp_rsps(&ram).len(), 1, "no spurious TXRSP");

            // Deactivate: warm shutdown (spec 6.4) stops
            // offers, drains, cleans and withdraws PL2/L1
            // copies while the link stays up, then the wire
            // deactivates. Bounded wait for link down, then
            // a snoop is refused LinkDown with no credit
            // pulse.
            let l = link_in.clone();
            sim.tick_with(|| l.call(false));
            // Spec geometry scan: 2048 sets, two passes.
            for _ in 0..12000 {
                if !cpu.snoop_port.borrow().state_wire.link_up() {
                    break;
                }
                sim.tick();
            }
            assert!(!cpu.snoop_port.borrow().state_wire.link_up());
            assert_eq!(cpu.snoop_port.borrow().state_ws_done_count, 1);
            let errors_before = cpu.snoop_port.borrow().state_wire_error_count;
            let pulses_before: u64 = ram.borrow().credit_snp_pulses;
            let s = snp_in.clone();
            let flit = snp(SnoopOp::Query, false, 0x3000, 103, false);
            sim.tick_with(|| s.call(flit));
            for _ in 0..50 {
                sim.tick();
            }
            assert_eq!(
                cpu.snoop_port.borrow().state_wire_error_count,
                errors_before + 1
            );
            let pulses: u64 = ram.borrow().credit_snp_pulses;
            assert_eq!(pulses, pulses_before, "down link consumes no credit");
        })
        .expect("spawn");
    handle.join().expect("thread panicked");
}
