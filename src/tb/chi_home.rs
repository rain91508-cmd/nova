//! `ChiHomeMemCL` — CHI home-node memory responder for the
//! composed CPU (PL2 spec 5.1-5.2/6.1-6.3). This is the
//! platform/testbench side of the sole external wire: it
//! configures and activates the link, answers TXREQ
//! transactions from a line memory (CompData fills, DBID
//! write-data phases, CleanUnique/maintenance Comp, exact
//! ReadNoSnp/WriteNoSnp with byte enables and the exclusive
//! monitor verdict), returns link credits on every channel,
//! and logs TX flits and credit pulses for observation.
//! Demand, writeback and NC traffic therefore never needs
//! the legacy `PL2MemReq` port in a composed harness; that
//! port remains the standalone PL2 block-test form.
//!
//! Memory is 8192 lines indexed by line number modulo 1024
//! (the composed-test address window), zero-initialized;
//! preload with `write_word`/`write_u64` before elaboration.

use crate::cl::o3_cpu::SnoopPortCL;
use crate::cl::pl2_chi::ChiReqOp;
use crate::cl::pl2_flit::{ChiLinkWidths, ChiPlatformBinding, DatFlit, ReqFlit};
use crate::cl::types::{CacheLineBytes, CACHE_LINE_ZERO};
use ratchet::{bind, cl_component, cl_impl, Caller, ClTrace, CompHandle, Pending, PendingBatch};

pub const CHI_HOME_LINES: usize = 8192;
const LOG_DEPTH: usize = 128;
const OUT_DEPTH: usize = 32;
const PEND_WRITES: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PendWrite {
    valid: bool,
    txn_id: u16,
    dbid: u16,
    addr: u64,
    size: u8,
    op: ChiReqOp,
    excl: bool,
    beat_mask: u8,
    beats_seen: u8,
    error: bool,
    exok: bool,
}
const PEND_WRITE_EMPTY: PendWrite = PendWrite {
    valid: false,
    txn_id: 0,
    dbid: 0,
    addr: 0,
    size: 0,
    op: ChiReqOp::WriteBackFull,
    excl: false,
    beat_mask: 0,
    beats_seen: 0,
    error: false,
    exok: false,
};

/// All mutable responder state in one field: the pure
/// helpers take this single `&mut` (CL summary rule).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct HomeState {
    pub mem: [CacheLineBytes; CHI_HOME_LINES],
    pub rsp_q: [u64; OUT_DEPTH],
    pub rsp_head: usize,
    pub rsp_count: usize,
    pub dat_q: [[u64; 6]; OUT_DEPTH],
    pub dat_head: usize,
    pub dat_count: usize,
    pub pend_writes: [PendWrite; PEND_WRITES],
    pub next_dbid: u16,
    pub excl_valid: bool,
    pub excl_addr: u64,
    pub excl_size: u8,
    pub retry_done: bool,
}
pub const HOME_STATE_EMPTY: HomeState = HomeState {
    mem: [CACHE_LINE_ZERO; CHI_HOME_LINES],
    rsp_q: [0; OUT_DEPTH],
    rsp_head: 0,
    rsp_count: 0,
    dat_q: [[0; 6]; OUT_DEPTH],
    dat_head: 0,
    dat_count: 0,
    pend_writes: [PEND_WRITE_EMPTY; PEND_WRITES],
    next_dbid: 0x40,
    excl_valid: false,
    excl_addr: 0,
    excl_size: 0,
    retry_done: false,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct HomeDelta {
    pop_rsp: bool,
    pop_dat: bool,
    pop_manual_rsp: bool,
    pop_manual_dat: bool,
    pop_manual_link: bool,
    stage_next: u8,
    req_credit_sent: u8,
}

#[cl_component]
pub struct ChiHomeMemCL {
    #[state(default = HOME_STATE_EMPTY)]
    pub st: HomeState,
    #[state(default = 0)]
    st_stage: u8,
    #[state(default = [[0; 2]; LOG_DEPTH])]
    pub req_log: [[u64; 2]; LOG_DEPTH],
    #[state(default = 0)]
    pub req_len: usize,
    #[state(default = [0; 64])]
    pub rsp_log: [u64; 64],
    #[state(default = 0)]
    pub rsp_len: usize,
    #[state(default = [[0; 6]; LOG_DEPTH])]
    pub dat_log: [[u64; 6]; LOG_DEPTH],
    #[state(default = 0)]
    pub dat_len: usize,
    /// TXREQ refused unanswered: target is not this home.
    #[state(default = 0)]
    pub state_wrong_home_count: u64,
    /// TX flits refused: source is not the bound local node.
    #[state(default = 0)]
    pub state_wrong_src_count: u64,
    /// TX flits that do not decode under the bound widths.
    #[state(default = 0)]
    pub state_bad_tx_count: u64,
    #[state(default = 0)]
    pub credit_snp_pulses: u64,
    #[state(default = 0)]
    pub credit_rsp_pulses: u64,
    #[state(default = 0)]
    pub credit_dat_pulses: u64,
    #[state(default = 0)]
    rsp_credit: u8,
    #[state(default = 0)]
    dat_credit: u8,
    #[state(default = 0)]
    req_credit_owed: u8,
    #[pending]
    q_req: PendingBatch<[u64; 2], 8>,
    #[pending]
    q_rsp: PendingBatch<u64, 8>,
    #[pending]
    q_dat: PendingBatch<[u64; 6], 8>,
    #[pending]
    q_credit_snp: PendingBatch<u8, 8>,
    #[pending]
    q_credit_rsp: PendingBatch<u8, 8>,
    #[pending]
    q_credit_dat: PendingBatch<u8, 8>,
    #[pending]
    next_delta: Pending<HomeDelta>,
    // Manual peer drive (held grant, LCrdReturn, link
    // deactivation) merged into the home drive so each wire
    // callee keeps exactly one calling action.
    #[pending(vis = pipe)]
    q_manual_req: Pending<[u64; 2]>,
    #[pending(vis = pipe)]
    q_manual_rsp: Pending<u64>,
    #[pending(vis = pipe)]
    q_manual_dat: Pending<[u64; 6]>,
    #[pending(vis = pipe)]
    q_manual_link: Pending<bool>,
    #[caller]
    pub config_out: Caller<(u16, u16, u8), ()>,
    /// Platform binding (identities, cap, bound widths);
    /// sent once at stage 0 in place of the tuple config.
    #[caller]
    pub platform_out: Caller<ChiPlatformBinding, ()>,
    #[caller]
    pub link_out: Caller<bool, ()>,
    #[caller]
    pub rx_rsp_out: Caller<u64, ()>,
    #[caller]
    pub rx_dat_out: Caller<[u64; 6], ()>,
    #[caller]
    pub tx_req_credit_out: Caller<u8, ()>,
    // Elaboration config (plain fields, survive reset).
    pub local_node: u16,
    pub home_node: u16,
    pub cap: u8,
    /// Bound link field widths; production by default.
    pub widths: ChiLinkWidths,
    /// Answer CleanUnique/MakeUnique with a Unique Comp.
    /// Clear it to hold the grant for a manual peer drive.
    pub auto_clean_unique: bool,
    /// Hold TXDAT credit returns (credit-stall scenarios);
    /// the peer then drives LCrdReturn manually.
    pub hold_tx_dat_credit: bool,
    /// Resp code returned on allocating-read CompData beats.
    pub read_resp: u8,
    /// Fault any transfer whose span covers `error_addr`.
    pub error_en: bool,
    pub error_addr: u64,
    /// RetryAck+PCrdGrant the first allocating read once.
    pub retry_first_read: bool,
}

impl ChiHomeMemCL {
    pub fn construct() -> Self {
        Self::cl_new(
            1,
            0,
            8,
            ChiLinkWidths::PRODUCTION,
            true,
            false,
            0b010,
            false,
            0,
            false,
        )
    }
    fn line_idx(paddr: u64) -> usize {
        ((paddr >> 6) as usize) % CHI_HOME_LINES
    }
    pub fn write_word(&mut self, paddr: u64, word: u32) {
        let line = Self::line_idx(paddr);
        let off = (paddr & 63) as usize;
        self.st.mem[line][off..off + 4].copy_from_slice(&word.to_le_bytes());
    }
    pub fn write_u64(&mut self, paddr: u64, v: u64) {
        let line = Self::line_idx(paddr);
        let off = (paddr & 63) as usize;
        self.st.mem[line][off..off + 8].copy_from_slice(&v.to_le_bytes());
    }
    pub fn read_u64(&self, paddr: u64) -> u64 {
        let line = Self::line_idx(paddr);
        let off = (paddr & 63) as usize;
        u64::from_le_bytes(self.st.mem[line][off..off + 8].try_into().unwrap())
    }
    pub fn peek_line(&self, paddr: u64) -> CacheLineBytes {
        self.st.mem[Self::line_idx(paddr)]
    }
    /// Decoded TXREQ log in arrival order.
    pub fn req_flits(&self) -> Vec<ReqFlit> {
        self.req_log[..self.req_len]
            .iter()
            .filter_map(|w| ReqFlit::decode_with(*w, self.widths).ok())
            .collect()
    }
    pub fn dat_flits(&self) -> Vec<DatFlit> {
        self.dat_log[..self.dat_len]
            .iter()
            .filter_map(|w| DatFlit::decode_with(*w, self.widths).ok())
            .collect()
    }
}

/// Bind the home responder to the composed CPU wire port:
/// TX flits and credit pulses into the home, configuration,
/// link activation, RX responses and TXREQ credit returns
/// back into the port. Replaces the default wire sink.
pub fn bind_chi_home(sp: &CompHandle<SnoopPortCL>, home: &CompHandle<ChiHomeMemCL>) {
    {
        let mut p = sp.borrow_mut();
        bind(&mut p.tx_req_out, home, ChiHomeMemCL::tx_req_in_ref());
        bind(&mut p.tx_rsp_out, home, ChiHomeMemCL::tx_rsp_in_ref());
        bind(&mut p.tx_dat_out, home, ChiHomeMemCL::tx_dat_in_ref());
        bind(
            &mut p.rx_snp_credit_out,
            home,
            ChiHomeMemCL::credit_snp_in_ref(),
        );
        bind(
            &mut p.rx_rsp_credit_out,
            home,
            ChiHomeMemCL::credit_rsp_in_ref(),
        );
        bind(
            &mut p.rx_dat_credit_out,
            home,
            ChiHomeMemCL::credit_dat_in_ref(),
        );
    }
    {
        let mut h = home.borrow_mut();
        bind(&mut h.config_out, sp, SnoopPortCL::chi_config_in_ref());
        bind(&mut h.platform_out, sp, SnoopPortCL::chi_platform_in_ref());
        bind(&mut h.link_out, sp, SnoopPortCL::chi_link_cmd_in_ref());
        bind(&mut h.rx_rsp_out, sp, SnoopPortCL::rx_rsp_in_ref());
        bind(&mut h.rx_dat_out, sp, SnoopPortCL::rx_dat_in_ref());
        bind(
            &mut h.tx_req_credit_out,
            sp,
            SnoopPortCL::tx_req_credit_in_ref(),
        );
    }
}

#[cl_impl]
impl ChiHomeMemCL {
    #[callee]
    pub fn tx_req_in(&mut self, words: [u64; 2]) {
        self.q_req.push(words);
    }
    #[callee]
    pub fn tx_rsp_in(&mut self, word: u64) {
        self.q_rsp.push(word);
    }
    #[callee]
    pub fn tx_dat_in(&mut self, words: [u64; 6]) {
        self.q_dat.push(words);
    }
    #[callee]
    pub fn credit_snp_in(&mut self, pulses: u8) {
        self.q_credit_snp.push(pulses);
    }
    #[callee]
    pub fn credit_rsp_in(&mut self, pulses: u8) {
        self.q_credit_rsp.push(pulses);
    }
    #[callee]
    pub fn credit_dat_in(&mut self, pulses: u8) {
        self.q_credit_dat.push(pulses);
    }
    /// Manual TXREQ drive (wrong-home/wrong-source peer
    /// scenarios); merged into the home intake in commit so
    /// `tx_req_in` keeps its single calling action.
    #[callee(rdy = !self.q_manual_req.valid())]
    pub fn manual_req_in(&mut self, words: [u64; 2]) {
        self.q_manual_req.set(words);
    }
    #[callee(rdy = !self.q_manual_rsp.valid())]
    pub fn manual_rsp_in(&mut self, word: u64) {
        self.q_manual_rsp.set(word);
    }
    #[callee(rdy = !self.q_manual_dat.valid())]
    pub fn manual_dat_in(&mut self, words: [u64; 6]) {
        self.q_manual_dat.set(words);
    }
    #[callee(rdy = !self.q_manual_link.valid())]
    pub fn manual_link_in(&mut self, up: bool) {
        self.q_manual_link.set(up);
    }

    #[once]
    pub fn up_serve(&mut self) {
        let mut delta = HomeDelta {
            pop_rsp: false,
            pop_dat: false,
            pop_manual_rsp: false,
            pop_manual_dat: false,
            pop_manual_link: false,
            stage_next: self.st_stage,
            req_credit_sent: 0,
        };
        if self.st_stage == 0 {
            // Exactly one config application: the platform
            // binding (tuple `config_out` stays bound for
            // compat but is not sent on this path).
            if self.platform_out.rdy() {
                self.platform_out.call(ChiPlatformBinding {
                    local_node: self.local_node,
                    home_node: self.home_node,
                    cap: self.cap,
                    widths: self.widths,
                });
                delta.stage_next = 1;
            }
        } else if self.st_stage == 1 {
            if self.link_out.rdy() {
                self.link_out.call(true);
                delta.stage_next = 2;
            }
        } else {
            if self.q_manual_link.valid() && self.link_out.rdy() {
                self.link_out.call(self.q_manual_link.peek());
                delta.pop_manual_link = true;
            }
            if self.q_manual_rsp.valid() && self.rsp_credit > 0 && self.rx_rsp_out.rdy() {
                self.rx_rsp_out.call(self.q_manual_rsp.peek());
                delta.pop_manual_rsp = true;
            } else if self.st.rsp_count > 0 && self.rsp_credit > 0 && self.rx_rsp_out.rdy() {
                self.rx_rsp_out.call(self.st.rsp_q[self.st.rsp_head]);
                delta.pop_rsp = true;
            }
            if self.q_manual_dat.valid() && self.dat_credit > 0 && self.rx_dat_out.rdy() {
                self.rx_dat_out.call(self.q_manual_dat.peek());
                delta.pop_manual_dat = true;
            } else if self.st.dat_count > 0 && self.dat_credit > 0 && self.rx_dat_out.rdy() {
                self.rx_dat_out.call(self.st.dat_q[self.st.dat_head]);
                delta.pop_dat = true;
            }
            if self.req_credit_owed > 0 && self.tx_req_credit_out.rdy() {
                self.tx_req_credit_out.call(self.req_credit_owed);
                delta.req_credit_sent = self.req_credit_owed;
            }
        }
        self.next_delta.set(delta);
    }

    #[commit]
    pub fn commit(&mut self) {
        let cfg = HomeCfg {
            local_node: self.local_node,
            home_node: self.home_node,
            widths: self.widths,
            auto_clean_unique: self.auto_clean_unique,
            read_resp: self.read_resp,
            error_en: self.error_en,
            error_addr: self.error_addr,
            retry_first_read: self.retry_first_read,
        };
        if let Some(delta) = self.next_delta.try_consume() {
            if delta.stage_next != self.st_stage {
                self.st_stage = delta.stage_next;
                if delta.stage_next == 1 {
                    // Granted RX credits for the configured cap.
                    self.rsp_credit = self.cap;
                    self.dat_credit = self.cap;
                }
            }
            if delta.pop_rsp && self.st.rsp_count > 0 {
                self.st.rsp_head = (self.st.rsp_head + 1) % OUT_DEPTH;
                self.st.rsp_count -= 1;
                self.rsp_credit = self.rsp_credit.wrapping_sub(1);
            }
            if delta.pop_dat && self.st.dat_count > 0 {
                self.st.dat_head = (self.st.dat_head + 1) % OUT_DEPTH;
                self.st.dat_count -= 1;
                self.dat_credit = self.dat_credit.wrapping_sub(1);
            }
            self.req_credit_owed = self.req_credit_owed.wrapping_sub(delta.req_credit_sent);
            if delta.pop_manual_rsp {
                let _ = self.q_manual_rsp.try_consume();
                self.rsp_credit = self.rsp_credit.wrapping_sub(1);
            }
            if delta.pop_manual_dat {
                let _ = self.q_manual_dat.try_consume();
                self.dat_credit = self.dat_credit.wrapping_sub(1);
            }
            if delta.pop_manual_link {
                let _ = self.q_manual_link.try_consume();
            }
        }
        for pulses in self.q_credit_snp.drain() {
            self.credit_snp_pulses = self.credit_snp_pulses.wrapping_add(pulses as u64);
        }
        for pulses in self.q_credit_rsp.drain() {
            self.credit_rsp_pulses = self.credit_rsp_pulses.wrapping_add(pulses as u64);
            self.rsp_credit = self.rsp_credit.saturating_add(pulses).min(self.cap);
        }
        for pulses in self.q_credit_dat.drain() {
            self.credit_dat_pulses = self.credit_dat_pulses.wrapping_add(pulses as u64);
            self.dat_credit = self.dat_credit.saturating_add(pulses).min(self.cap);
        }
        // TXRSP/TXDAT arrivals return one TX credit each via
        // LCrdReturn on the matching RX channel (unless held).
        for word in self.q_rsp.drain() {
            if self.rsp_len < 64 {
                self.rsp_log[self.rsp_len] = word;
                self.rsp_len += 1;
            }
            // Decode under the bound widths (counted if it
            // does not); the LCrdReturn is a link-peer
            // function, so it returns regardless of the
            // flit's target node (a snoop response may name
            // another requester/home).
            if pure::RspFlit::decode_with(word, self.widths).is_err() {
                self.state_bad_tx_count = self.state_bad_tx_count.wrapping_add(1);
            }
            let w = pure::rsp_lcrd(self.home_node, self.local_node, self.widths);
            pure::push_rsp(&mut self.st, w);
        }
        for words in self.q_dat.drain() {
            if self.dat_len < LOG_DEPTH {
                self.dat_log[self.dat_len] = words;
                self.dat_len += 1;
            }
            if pure::DatFlit::decode_with(words, self.widths).is_err() {
                self.state_bad_tx_count = self.state_bad_tx_count.wrapping_add(1);
            }
            if !self.hold_tx_dat_credit {
                let w = pure::dat_lcrd(self.home_node, self.local_node, self.widths);
                pure::push_dat(&mut self.st, w);
            }
            pure::on_write_data(cfg, &mut self.st, words);
        }
        for words in self.q_req.drain() {
            if self.req_len < LOG_DEPTH {
                self.req_log[self.req_len] = words;
                self.req_len += 1;
            }
            self.req_credit_owed = self.req_credit_owed.saturating_add(1);
            match pure::on_req(cfg, &mut self.st, words) {
                1 => {
                    self.state_wrong_home_count = self.state_wrong_home_count.wrapping_add(1);
                }
                2 => {
                    self.state_wrong_src_count = self.state_wrong_src_count.wrapping_add(1);
                }
                3 => {
                    self.state_bad_tx_count = self.state_bad_tx_count.wrapping_add(1);
                }
                _ => {}
            }
        }
        if let Some(words) = self.q_manual_req.try_consume() {
            if self.req_len < LOG_DEPTH {
                self.req_log[self.req_len] = words;
                self.req_len += 1;
            }
            self.req_credit_owed = self.req_credit_owed.saturating_add(1);
            match pure::on_req(cfg, &mut self.st, words) {
                1 => {
                    self.state_wrong_home_count = self.state_wrong_home_count.wrapping_add(1);
                }
                2 => {
                    self.state_wrong_src_count = self.state_wrong_src_count.wrapping_add(1);
                }
                3 => {
                    self.state_bad_tx_count = self.state_bad_tx_count.wrapping_add(1);
                }
                _ => {}
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct HomeCfg {
    pub local_node: u16,
    pub home_node: u16,
    pub widths: ChiLinkWidths,
    pub auto_clean_unique: bool,
    pub read_resp: u8,
    pub error_en: bool,
    pub error_addr: u64,
    pub retry_first_read: bool,
}

#[ratchet::cl_pure]
pub mod pure {
    use super::{
        HomeCfg, HomeState, PendWrite, CHI_HOME_LINES, OUT_DEPTH, PEND_WRITES, PEND_WRITE_EMPTY,
    };
    use crate::cl::pl2_chi::ChiReqOp;
    pub use crate::cl::pl2_flit::pure::{DatFlit, ReqFlit, RspFlit};
    pub mod pure {
        pub use crate::cl::pl2_flit::pure::{DatFlit, ReqFlit, RspFlit};
    }
    use crate::cl::pl2_flit::{ChiDatOp, ChiLinkWidths, ChiRspOp, RespErr};
    use crate::cl::types::CacheLineBytes;

    pub fn rsp_lcrd(home: u16, local: u16, widths: ChiLinkWidths) -> u64 {
        match pure::RspFlit::encode_with(pure::RspFlit::lcrd_return(home, local), widths) {
            Ok(w) => w,
            Err(_) => 0,
        }
    }
    pub fn dat_lcrd(home: u16, local: u16, widths: ChiLinkWidths) -> [u64; 6] {
        match pure::DatFlit::encode_with(pure::DatFlit::lcrd_return(home, local), widths) {
            Ok(w) => w,
            Err(_) => [0; 6],
        }
    }

    pub fn push_rsp(st: &mut HomeState, word: u64) {
        if st.rsp_count < OUT_DEPTH {
            let tail = (st.rsp_head + st.rsp_count) % OUT_DEPTH;
            st.rsp_q[tail] = word;
            st.rsp_count += 1;
        }
    }
    pub fn push_dat(st: &mut HomeState, words: [u64; 6]) {
        if st.dat_count < OUT_DEPTH {
            let tail = (st.dat_head + st.dat_count) % OUT_DEPTH;
            st.dat_q[tail] = words;
            st.dat_count += 1;
        }
    }
    fn rsp_flit(cfg: HomeCfg, op: ChiRspOp, txn_id: u16, resp: u8, err: RespErr, dbid: u16) -> u64 {
        let flit = RspFlit {
            qos: 0,
            tgt_node: cfg.local_node,
            src_node: cfg.home_node,
            txn_id,
            op,
            resp,
            resp_err: err,
            dbid,
            pcrd_type: 0,
        };
        match pure::RspFlit::encode_with(flit, cfg.widths) {
            Ok(w) => w,
            Err(_) => 0,
        }
    }
    fn dat_beat(
        cfg: HomeCfg,
        txn_id: u16,
        resp: u8,
        err: RespErr,
        dbid: u16,
        beat: usize,
        line: &CacheLineBytes,
    ) -> [u64; 6] {
        let mut data = [0u64; 4];
        let mut wi = 0usize;
        while wi < 4 {
            let off = beat * 32 + wi * 8;
            let mut word = 0u64;
            let mut b = 0usize;
            while b < 8 {
                word |= (line[off + b] as u64).wrapping_shl((b * 8) as u32);
                b += 1;
            }
            data[wi] = word;
            wi += 1;
        }
        let flit = DatFlit {
            qos: 0,
            tgt_node: cfg.local_node,
            src_node: cfg.home_node,
            txn_id,
            op: ChiDatOp::CompData,
            resp,
            resp_err: err,
            dbid,
            data_id: if beat == 0 { 0b00 } else { 0b10 },
            be: u32::MAX,
            data,
        };
        match pure::DatFlit::encode_with(flit, cfg.widths) {
            Ok(w) => w,
            Err(_) => [0; 6],
        }
    }
    fn span_error(cfg: HomeCfg, addr: u64, size: usize) -> bool {
        cfg.error_en && cfg.error_addr >= addr && cfg.error_addr < addr.wrapping_add(size as u64)
    }
    /// Verdict: 0 answered, 1 wrong home (refused
    /// unanswered), 2 wrong source, 3 undecodable under
    /// the bound widths / unknown op.
    pub fn on_req(cfg: HomeCfg, st: &mut HomeState, words: [u64; 2]) -> u8 {
        let flit = match pure::ReqFlit::decode_with(words, cfg.widths) {
            Ok(f) => f,
            Err(_) => return 3,
        };
        if flit.tgt_node != cfg.home_node {
            return 1;
        }
        if flit.src_node != cfg.local_node {
            return 2;
        }
        let op = match pure::ReqFlit::op(flit) {
            Some(o) => o,
            None => return 3,
        };
        let size = 1usize << flit.size;
        match op {
            ChiReqOp::ReadClean | ChiReqOp::ReadUnique => {
                if cfg.retry_first_read && !st.retry_done && flit.allow_retry {
                    st.retry_done = true;
                    let mut retry = RspFlit {
                        qos: 0,
                        tgt_node: cfg.local_node,
                        src_node: cfg.home_node,
                        txn_id: flit.txn_id,
                        op: ChiRspOp::RetryAck,
                        resp: 0,
                        resp_err: RespErr::Ok,
                        dbid: 0,
                        pcrd_type: 1,
                    };
                    if let Ok(w) = pure::RspFlit::encode_with(retry, cfg.widths) {
                        push_rsp(st, w);
                    }
                    retry.op = ChiRspOp::PCrdGrant;
                    if let Ok(w) = pure::RspFlit::encode_with(retry, cfg.widths) {
                        push_rsp(st, w);
                    }
                    return 0;
                }
                let line = st.mem[((flit.addr >> 6) as usize) % CHI_HOME_LINES];
                let error = span_error(cfg, flit.addr & !63, 64);
                let (resp, err) = if error {
                    (0, RespErr::DataError)
                } else {
                    (cfg.read_resp, RespErr::Ok)
                };
                let mut beat = 0usize;
                while beat < 2 {
                    let w = dat_beat(cfg, flit.txn_id, resp, err, 0x20, beat, &line);
                    push_dat(st, w);
                    beat += 1;
                }
            }
            ChiReqOp::ReadNoSnp => {
                let line = st.mem[((flit.addr >> 6) as usize) % CHI_HOME_LINES];
                let error = span_error(cfg, flit.addr, size);
                let exok = flit.excl && !error;
                if exok {
                    st.excl_valid = true;
                    st.excl_addr = flit.addr;
                    st.excl_size = size as u8;
                }
                let err = if error {
                    RespErr::DataError
                } else if exok {
                    RespErr::ExOk
                } else {
                    RespErr::Ok
                };
                let off = (flit.addr & 63) as usize;
                let mut beat = 0usize;
                while beat < 2 {
                    if off < (beat + 1) * 32 && off + size > beat * 32 {
                        let w = dat_beat(cfg, flit.txn_id, 0, err, 0x21, beat, &line);
                        push_dat(st, w);
                    }
                    beat += 1;
                }
            }
            ChiReqOp::WriteBackFull
            | ChiReqOp::WriteCleanFull
            | ChiReqOp::WriteNoSnpFull
            | ChiReqOp::WriteNoSnpPtl => {
                let dbid_mask: u16 = (1u16 << cfg.widths.dbid_bits) - 1;
                let dbid = st.next_dbid & dbid_mask;
                st.next_dbid = st.next_dbid.wrapping_add(1) & dbid_mask;
                if st.next_dbid == 0 {
                    st.next_dbid = 1 & dbid_mask;
                }
                let error = span_error(cfg, flit.addr, size);
                let mut exok = false;
                if flit.excl {
                    exok =
                        st.excl_valid && st.excl_addr == flit.addr && st.excl_size as usize == size;
                    st.excl_valid = false;
                } else if st.excl_valid
                    && flit.addr < st.excl_addr.wrapping_add(st.excl_size as u64)
                    && st.excl_addr < flit.addr.wrapping_add(size as u64)
                {
                    st.excl_valid = false;
                }
                let off = (flit.addr & 63) as usize;
                let mut beat_mask = 0u8;
                if off < 32 {
                    beat_mask |= 0b01;
                }
                if off + size > 32 {
                    beat_mask |= 0b10;
                }
                if op == ChiReqOp::WriteBackFull || op == ChiReqOp::WriteCleanFull {
                    beat_mask = 0b11;
                }
                let mut wi = 0usize;
                while wi < PEND_WRITES {
                    if !st.pend_writes[wi].valid {
                        st.pend_writes[wi] = PendWrite {
                            valid: true,
                            txn_id: flit.txn_id,
                            dbid,
                            addr: flit.addr,
                            size: size as u8,
                            op,
                            excl: flit.excl,
                            beat_mask,
                            beats_seen: 0,
                            error,
                            exok,
                        };
                        break;
                    }
                    wi += 1;
                }
                let rsp_op = if flit.order == 0b11 {
                    ChiRspOp::DBIDRespOrd
                } else {
                    ChiRspOp::DBIDResp
                };
                let w = rsp_flit(cfg, rsp_op, flit.txn_id, 0, RespErr::Ok, dbid);
                push_rsp(st, w);
            }
            ChiReqOp::CleanUnique | ChiReqOp::MakeUnique => {
                if cfg.auto_clean_unique {
                    let w = rsp_flit(cfg, ChiRspOp::Comp, flit.txn_id, 0b010, RespErr::Ok, 0);
                    push_rsp(st, w);
                }
            }
            ChiReqOp::CleanShared
            | ChiReqOp::CleanInvalid
            | ChiReqOp::MakeInvalid
            | ChiReqOp::Evict => {
                let resp = if op == ChiReqOp::CleanShared {
                    0b001
                } else {
                    0
                };
                let w = rsp_flit(cfg, ChiRspOp::Comp, flit.txn_id, resp, RespErr::Ok, 0);
                push_rsp(st, w);
            }
            ChiReqOp::PCrdReturn => {}
        }
        0
    }
    pub fn on_write_data(cfg: HomeCfg, st: &mut HomeState, words: [u64; 6]) {
        let flit = match pure::DatFlit::decode_with(words, cfg.widths) {
            Ok(f) => f,
            Err(_) => return,
        };
        if flit.op != ChiDatOp::CopyBackWrData && flit.op != ChiDatOp::NonCopyBackWrData {
            return;
        }
        let beat = match flit.data_id {
            0b00 => 0usize,
            0b10 => 1usize,
            _ => return,
        };
        let mut idx = 0usize;
        while idx < PEND_WRITES {
            let slot = st.pend_writes[idx];
            if !slot.valid || slot.dbid != flit.txn_id {
                idx += 1;
                continue;
            }
            // Apply enabled bytes unless faulted or a lost
            // exclusive reservation (the SC is not performed).
            if !slot.error && (!slot.excl || slot.exok) {
                let line_idx = ((slot.addr >> 6) as usize) % CHI_HOME_LINES;
                let mut lane = 0usize;
                while lane < 32 {
                    if flit.be & (1u32 << lane) != 0 {
                        let byte = (flit.data[lane / 8] >> ((lane % 8) * 8)) as u8;
                        st.mem[line_idx][beat * 32 + lane] = byte;
                    }
                    lane += 1;
                }
            }
            st.pend_writes[idx].beats_seen |= 1u8 << beat;
            if st.pend_writes[idx].beats_seen == slot.beat_mask {
                st.pend_writes[idx] = PEND_WRITE_EMPTY;
                let resp = match slot.op {
                    ChiReqOp::WriteCleanFull => 0b010,
                    _ => 0,
                };
                let err = if slot.error {
                    RespErr::NonDataError
                } else if slot.excl && slot.exok {
                    RespErr::ExOk
                } else {
                    RespErr::Ok
                };
                let w = rsp_flit(cfg, ChiRspOp::Comp, slot.txn_id, resp, err, slot.dbid);
                push_rsp(st, w);
            }
            break;
        }
    }
}
