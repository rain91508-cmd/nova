//! UVM-style verification for the LSQ paired-neighbour slice
//! (ADR-0005): the full `LsqV2Subsystem` composed with a real
//! `L1DCacheCL` on the paired ports and a testbench direct-DTLB
//! responder on the fast lane. The MMU direct lane (B63) stays
//! live for store/vector and for scalar refusal fallback.
//!
//! Methodology: tap monitors on prologue/continuation/status/
//! echo/direct interfaces feed a tagged scoreboard keyed by
//! `(tid, idx, occurrence)` (the LRQ `cflow_hint` key is reused
//! after it frees) with exactly-once checks; functional coverage
//! (outcome coverpoint with illegal bins + outcome transitions)
//! must close. Expected data derives from the line-seed
//! reference model, never from the DUT.

use std::collections::HashMap;

use nova::cl::l1dcache::{bind_l1d_snoop_ack_sink, L1DCacheCL, SnoopAckSinkCL, SpecLookupSinkCL};
use nova::cl::lsq_v2::load_unit::{
    LoadPaReq, LoadPaResp, ScalarExecLoadReq, SCALAR_EXEC_LOAD_EMPTY,
};
use nova::cl::lsq_v2::merge_buffer::{MbCreateVecLoadOut, MbVrfWriteBatch};
use nova::cl::lsq_v2::parent::{
    LsqV2Minimal, LsqV2ParentCL, ParentInsertLoadReq, ParentInsertLoadResp, ParentInsertStoreReq,
    ParentInsertStoreResp, ParentScalarRespOut, ParentSquashReq, ParentViolationSignal,
    ParentWakeupOut, WAKE_EARLY, WAKE_NACK,
};
use nova::cl::lsq_v2::store_unit::{
    ExecStoreDataReq, ScalarExecStoreAddrReq, EXEC_STORE_DATA_EMPTY,
    SCALAR_EXEC_STORE_ADDR_EMPTY,
};
use nova::cl::lsq_v2::psq::{PsqAsyncFaultOut, PsqDrainPaReq};
use nova::cl::lsq_v2::types::{
    CflowBeat, DtlbTranslateReq, DtlbTranslateResult, BANK_BYTE_EMPTY, CFLOW_BEAT_EMPTY,
    DTLB_TRANSLATE_RESULT_EMPTY,
};
use nova::cl::types::{
    CacheCtrlAck, CacheLineBytes, DcacheBankByte, DirectDtlbReq, DirectDtlbResp, EvictNotify,
    FaultInfo, L1DPL2LoadReq, L1DPL2LoadResp, L1DPL2StoreReq, LoadDCacheResp, LoadToDCacheReq,
    PL2RefillPush, PairedLoadContinuation, PairedLoadPrologue, PairedLoadResp, PairedLoadStatus,
    StoreDCacheResp, CACHE_LINE_ZERO, DCACHE_BANK_MAP_EMPTY, DIRECT_DTLB_FAST_MISS,
    DIRECT_DTLB_FAULT, DIRECT_DTLB_HIT, FAULT_NONE, MEM_TYPE_CACHEABLE, MEM_TYPE_NC,
};
use ratchet::{
    bind, cl_component, cl_impl, Caller, CompHandle, Next, PendingBatch, Sim, TapReceiver,
};
use ratchet::{ClTrace, ProbeVal};
use ratchet_verify::prelude::{Coverpoint, Transitions};

type Dut = L1DCacheCL<16, 2, 3, 12, 4, 8>;
type ParT = LsqV2ParentCL<24, 32, 16, 8, 1>;

fn line_seed(line: u64) -> CacheLineBytes {
    let mut b = CACHE_LINE_ZERO;
    for i in 0..64 {
        b[i] = ((line >> 6) as u8).wrapping_mul(37).wrapping_add(i as u8);
    }
    b
}
fn extract(line: u64, off: usize, size: usize) -> u64 {
    let bytes = line_seed(line & !0x3F);
    let mut out = 0u64;
    for i in 0..size.min(8) {
        out |= (bytes[off + i] as u64) << (i * 8);
    }
    out
}

// ---------------------------------------------------------------- sinks
macro_rules! sink {
    ($name:ident, $msg:ty) => {
        #[cl_component]
        struct $name {
            #[state(default = 0)]
            pub len: usize,
            #[pending]
            pub q: PendingBatch<$msg, 64>,
        }
        impl $name {
            fn construct() -> Self {
                Self::cl_new()
            }
        }
        #[cl_impl]
        impl $name {
            #[callee]
            pub fn recv(&mut self, msg: $msg) {
                self.q.push(msg);
            }
            #[commit]
            pub fn commit(&mut self) {
                for _m in self.q.drain() {
                    self.len += 1;
                }
            }
        }
    };
}
sink!(VecRespSink, MbCreateVecLoadOut);
sink!(VrfSink, MbVrfWriteBatch);
sink!(ViolSink, ParentViolationSignal);
sink!(StorePaSink, PsqDrainPaReq);
sink!(AsyncFaultSink, PsqAsyncFaultOut);
sink!(StoreRespSink, StoreDCacheResp);
sink!(Pl2StoreSink, L1DPL2StoreReq);
sink!(AckSink, CacheCtrlAck);
sink!(EvictSink, EvictNotify);

#[cl_component]
struct ScalarSink {
    #[state(default = [ParentScalarRespOut { valid: false, tid: 0, rob_idx: 0, dest_phys_reg: 0, data: 0, fault: FAULT_NONE, cluster_id: 0, iq_local_id: 0, is_store: false, is_sc: false }; 32])]
    pub log: [ParentScalarRespOut; 32],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    q: PendingBatch<ParentScalarRespOut, 8>,
}
impl ScalarSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl ScalarSink {
    #[callee]
    pub fn recv(&mut self, msg: ParentScalarRespOut) {
        self.q.push(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        for m in self.q.drain() {
            if self.len < 32 {
                self.log[self.len] = m;
                self.len += 1;
            }
        }
    }
}

// ---------------------------------------------------------------- direct DTLB responder
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct Plan {
    valid: bool,
    used: bool,
    vaddr: u64,
    outcome: u8,
    paddr: u64,
    memory_type: u8,
    fault_code: u64,
    walk_outcome: u8,
    walk_paddr: u64,
    walk_memory_type: u8,
    walk_fault_code: u64,
    walk_delay: usize,
}
const PLAN_EMPTY: Plan = Plan {
    valid: false,
    used: false,
    vaddr: 0,
    outcome: DIRECT_DTLB_HIT,
    paddr: 0,
    memory_type: MEM_TYPE_CACHEABLE,
    fault_code: 0,
    walk_outcome: DIRECT_DTLB_HIT,
    walk_paddr: 0,
    walk_memory_type: MEM_TYPE_CACHEABLE,
    walk_fault_code: 0,
    walk_delay: 0,
};
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct StagedResp {
    valid: bool,
    delay: usize,
    resp: DirectDtlbResp,
}
const STAGED_EMPTY: StagedResp = StagedResp {
    valid: false,
    delay: 0,
    resp: DirectDtlbResp {
        lane: 0,
        tid: 0,
        idx: 0,
        is_frag1: false,
        cflow_hint: 0,
        outcome: DIRECT_DTLB_HIT,
        paddr: 0,
        memory_type: MEM_TYPE_CACHEABLE,
        fault: FAULT_NONE,
    },
};

/// TB direct-DTLB responder: fast result the cycle after the
/// request (C1 broadcast), optional late walk result after a
/// fast miss. Registered before the subsystem so its `once`
/// emits before Parent's router in the same cycle.
#[cl_component]
struct DirectResponder {
    #[state(default = false)]
    pub stall: bool,
    #[state(default = [PLAN_EMPTY; 32])]
    pub plans: [Plan; 32],
    #[state(default = 0)]
    pub plan_len: usize,
    #[state(default = [STAGED_EMPTY; 16])]
    staged: [StagedResp; 16],
    #[next]
    staged_next: Next<[StagedResp; 16]>,
    #[state(default = 0)]
    pub req_len: usize,
    #[state(default = 0)]
    pub resp_len: usize,
    #[pending]
    pending_req: PendingBatch<DirectDtlbReq, 8>,
    #[caller]
    pub out_resp: Caller<DirectDtlbResp, ()>,
}
impl DirectResponder {
    fn construct() -> Self {
        Self::cl_new()
    }
    fn program(&mut self, plan: Plan) {
        self.plans[self.plan_len] = plan;
        self.plan_len += 1;
    }
}
#[cl_impl]
impl DirectResponder {
    #[callee(rdy = !self.stall)]
    pub fn recv_req(&mut self, req: DirectDtlbReq) {
        self.pending_req.push(req);
    }
    #[once]
    pub fn up_emit(&mut self) {
        let mut next = [STAGED_EMPTY; 16];
        let mut n = 0usize;
        let mut i = 0usize;
        while i < 16 {
            let st = self.staged[i];
            if st.valid {
                if st.delay == 0 {
                    if self.out_resp.try_call(st.resp).is_some() {
                        // emitted
                    } else if n < 16 {
                        next[n] = st;
                        n += 1;
                    }
                } else if n < 16 {
                    next[n] = StagedResp {
                        delay: st.delay - 1,
                        ..st
                    };
                    n += 1;
                }
            }
            i += 1;
        }
        self.staged_next.set(next);
    }
    #[commit]
    pub fn commit(&mut self) {
        for req in self.pending_req.drain() {
            self.req_len += 1;
            let mut plan = Plan {
                valid: true,
                outcome: DIRECT_DTLB_HIT,
                paddr: req.vaddr,
                memory_type: MEM_TYPE_CACHEABLE,
                ..PLAN_EMPTY
            };
            let mut i = 0usize;
            while i < self.plan_len {
                if self.plans[i].valid && !self.plans[i].used && self.plans[i].vaddr == req.vaddr {
                    plan = self.plans[i];
                    self.plans[i].used = true;
                    break;
                }
                i += 1;
            }
            let fault = if plan.outcome == DIRECT_DTLB_FAULT {
                FaultInfo {
                    fault_valid: true,
                    fault_code: plan.fault_code,
                    fault_addr: req.vaddr,
                    fault_addr2: 0,
                    fault_inst: 0,
                }
            } else {
                FAULT_NONE
            };
            let resp = DirectDtlbResp {
                lane: req.lane,
                tid: req.tid,
                idx: req.idx,
                is_frag1: req.is_frag1,
                cflow_hint: req.cflow_hint,
                outcome: plan.outcome,
                paddr: plan.paddr,
                memory_type: plan.memory_type,
                fault,
            };
            let mut slot = 0usize;
            while slot < 16 && self.staged[slot].valid {
                slot += 1;
            }
            if slot < 16 {
                self.staged[slot] = StagedResp {
                    valid: true,
                    delay: 0,
                    resp,
                };
                self.resp_len += 1;
            }
            if plan.outcome == DIRECT_DTLB_FAST_MISS && plan.walk_delay > 0 {
                let walk_fault = if plan.walk_outcome == DIRECT_DTLB_FAULT {
                    FaultInfo {
                        fault_valid: true,
                        fault_code: plan.walk_fault_code,
                        fault_addr: req.vaddr,
                        fault_addr2: 0,
                        fault_inst: 0,
                    }
                } else {
                    FAULT_NONE
                };
                let walk = DirectDtlbResp {
                    outcome: plan.walk_outcome,
                    paddr: plan.walk_paddr,
                    memory_type: plan.walk_memory_type,
                    fault: walk_fault,
                    ..resp
                };
                let mut slot = 0usize;
                while slot < 16 && self.staged[slot].valid {
                    slot += 1;
                }
                if slot < 16 {
                    self.staged[slot] = StagedResp {
                        valid: true,
                        delay: plan.walk_delay,
                        resp: walk,
                    };
                    self.resp_len += 1;
                }
            }
        }
    }
}

// ---------------------------------------------------------------- PL2 responder
#[cl_component]
struct Pl2Responder {
    #[state(default = 0)]
    pub delay: usize,
    #[state(default = [L1DPL2LoadReq { space: 0,tid: 0, order: 0,  phys_addr: 0, size: 0, idx: 0, is_frag1: false, memory_type: 0, want_refill: false, cflow_hint: 0, bank_map: DCACHE_BANK_MAP_EMPTY, use_bank_map: false, excl: false }; 32])]
    pub log: [L1DPL2LoadReq; 32],
    #[state(default = 0)]
    pub len: usize,
    #[state(default = [STAGED_PL2_EMPTY; 16])]
    staged: [StagedPl2; 16],
    #[next]
    staged_next: Next<[StagedPl2; 16]>,
    #[pending]
    pending_req: PendingBatch<L1DPL2LoadReq, 8>,
    #[caller]
    pub out_resp: Caller<L1DPL2LoadResp, ()>,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct StagedPl2 {
    valid: bool,
    delay: usize,
    resp: L1DPL2LoadResp,
}
const STAGED_PL2_EMPTY: StagedPl2 = StagedPl2 {
    valid: false,
    delay: 0,
    resp: L1DPL2LoadResp { space: 0,tid: 0,
        idx: 0,
        is_frag1: false,
        data: 0,
        fault: 0,
        cflow_hint: 0,
        phys_addr: 0,
        size: 0,
        beat_data: [0; 16],
        bank_map: DCACHE_BANK_MAP_EMPTY,
        use_bank_map: false,
        exok: false,
    },
};
impl Pl2Responder {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl Pl2Responder {
    #[callee]
    pub fn recv_req(&mut self, req: L1DPL2LoadReq) {
        self.pending_req.push(req);
    }
    #[once]
    pub fn up_emit(&mut self) {
        let mut next = [STAGED_PL2_EMPTY; 16];
        let mut n = 0usize;
        let mut i = 0usize;
        while i < 16 {
            let st = self.staged[i];
            if st.valid {
                if st.delay == 0 {
                    if self.out_resp.rdy() {
                        self.out_resp.call(st.resp);
                    } else if n < 16 {
                        next[n] = st;
                        n += 1;
                    }
                } else if n < 16 {
                    next[n] = StagedPl2 {
                        delay: st.delay - 1,
                        ..st
                    };
                    n += 1;
                }
            }
            i += 1;
        }
        self.staged_next.set(next);
    }
    #[commit]
    pub fn commit(&mut self) {
        for req in self.pending_req.drain() {
            if self.len < 32 {
                self.log[self.len] = req;
                self.len += 1;
            }
            let off = (req.phys_addr & 0x3F) as usize;
            let mut seed_bytes = CACHE_LINE_ZERO;
            let mut si = 0usize;
            while si < 64 {
                seed_bytes[si] = (((req.phys_addr & !0x3F) >> 6) as u8)
                    .wrapping_mul(37)
                    .wrapping_add(si as u8);
                si += 1;
            }
            let mut data = 0u64;
            let mut di = 0usize;
            while di < (req.size as usize) && di < 8 {
                data |= (seed_bytes[off + di] as u64) << (di * 8);
                di += 1;
            }
            let mut beat = [0u8; 16];
            if req.use_bank_map {
                let bytes = seed_bytes;
                let mut i = 0usize;
                while i < 16 {
                    if req.bank_map[i].present {
                        beat[i] = bytes[(req.bank_map[i].bankaddr as usize) * 16 + i];
                    }
                    i += 1;
                }
            }
            let mut slot = 0usize;
            while slot < 16 && self.staged[slot].valid {
                slot += 1;
            }
            if slot < 16 {
                self.staged[slot] = StagedPl2 {
                    valid: true,
                    delay: self.delay,
                    resp: L1DPL2LoadResp { space: 0,tid: 0,
                        idx: req.idx,
                        is_frag1: req.is_frag1,
                        data,
                        fault: 0,
                        cflow_hint: req.cflow_hint,
                        phys_addr: req.phys_addr,
                        size: req.size,
                        beat_data: beat,
                        bank_map: req.bank_map,
                        use_bank_map: req.use_bank_map,
                        exok: false,
                    },
                };
            }
        }
    }
}

// ---------------------------------------------------------------- legacy PA converter + MMU responder
const PA_REQ_EMPTY: LoadPaReq = LoadPaReq {
    valid: false,
    lane: 0,
    paddr: 0,
    size: 0,
    bank_map: [BANK_BYTE_EMPTY; 16],
    idx: 0,
    is_frag1: false,
    memory_type: 0,
    cflow_hint: 0,
    excl: false,
    tid: 0,
    order: 0,
    lrq_allocated: false,
};
const DC_RESP_EMPTY: LoadDCacheResp = LoadDCacheResp {tid: 0,
    idx: 0,
    is_frag1: false,
    data: 0,
    fault: 0,
    cflow_hint: 0,
    beat_data: [0; 16],
    exok: false,
    retry: false,
};

#[cl_component]
struct LegacyConverter {
    #[state(default = 0)]
    pub pa_len: usize,
    #[state(default = [LoadPaReq { valid: false, lane: 0, paddr: 0, size: 0, bank_map: [BANK_BYTE_EMPTY; 16], idx: 0, is_frag1: false, memory_type: 0, cflow_hint: 0, excl: false, tid: 0, order: 0, lrq_allocated: false }; 16])]
    pub pa_log: [LoadPaReq; 16],
    #[pending]
    pending_pa: PendingBatch<LoadPaReq, 8>,
    #[pending]
    pending_resp: PendingBatch<LoadDCacheResp, 8>,
    #[state(default = [PA_REQ_EMPTY; 8])]
    pa_q: [LoadPaReq; 8],
    #[state(default = 0)]
    pa_q_len: usize,
    #[state(default = [DC_RESP_EMPTY; 8])]
    resp_q: [LoadDCacheResp; 8],
    #[state(default = 0)]
    resp_q_len: usize,
    #[caller]
    pub out_load: [Caller<LoadToDCacheReq, ()>; 3],
    #[caller]
    pub out_resp: Caller<LoadPaResp, ()>,
}
impl LegacyConverter {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl LegacyConverter {
    #[callee]
    pub fn recv_pa(&mut self, req: LoadPaReq) {
        self.pending_pa.push(req);
    }
    #[callee]
    pub fn recv_resp(&mut self, resp: LoadDCacheResp) {
        self.pending_resp.push(resp);
    }
    #[once]
    pub fn up_emit(&mut self) {
        let mut pa_i = 0usize;
        while pa_i < self.pa_q_len {
            let req = &self.pa_q[pa_i];
            pa_i += 1;
            let mut bank_map = DCACHE_BANK_MAP_EMPTY;
            let mut i = 0usize;
            while i < 16 {
                bank_map[i] = DcacheBankByte {
                    present: req.bank_map[i].present,
                    bankaddr: req.bank_map[i].bankaddr,
                };
                i += 1;
            }
            assert!(req.lane < 3, "converter: independent load lane out of range");
            let _ = self.out_load[req.lane].try_call(LoadToDCacheReq { lane: req.lane, space: 0,tid: req.tid, order: 0,
                paddr: req.paddr,
                size: req.size,
                idx: req.idx,
                is_frag1: req.is_frag1,
                memory_type: req.memory_type,
                cflow_hint: req.cflow_hint,
                bank_map,
                use_bank_map: true,
                excl: req.excl,
            });
        }
        let mut resp_i = 0usize;
        while resp_i < self.resp_q_len {
            let resp = &self.resp_q[resp_i];
            resp_i += 1;
            let mut beat: CflowBeat = CFLOW_BEAT_EMPTY;
            beat.data = resp.beat_data;
            let _ = self.out_resp.try_call(LoadPaResp {
                valid: true,
                idx: resp.idx,
                is_frag1: resp.is_frag1,
                beat,
                fault: resp.fault,
                cflow_hint: resp.cflow_hint,
                exok: resp.exok,
            });
        }
    }
    #[commit]
    pub fn commit(&mut self) {
        self.pa_q_len = 0;
        for req in self.pending_pa.drain() {
            if self.pa_len < 16 {
                self.pa_log[self.pa_len] = req;
                self.pa_len += 1;
            }
            if self.pa_q_len < 8 {
                self.pa_q[self.pa_q_len] = req;
                self.pa_q_len += 1;
            }
        }
        self.resp_q_len = 0;
        for resp in self.pending_resp.drain() {
            if self.resp_q_len < 8 {
                self.resp_q[self.resp_q_len] = resp;
                self.resp_q_len += 1;
            }
        }
    }
}

/// TB responder on the MMU direct lane (B63): identity
/// translation, cacheable, no L1 data leg (the paired fast lane
/// owns the data probe for paired passes). Registered pending +
/// staged emit, mirroring DirectResponder: Parent up_route
/// presents the request and consumes the result in the same
/// once block, so a bypass responder would close a schedule
/// cycle.
#[cl_component]
struct MmuResponder {
    #[state(default = 0)]
    pub req_len: usize,
    #[pending]
    pending_req: PendingBatch<DtlbTranslateReq, 8>,
    #[state(default = [DTLB_TRANSLATE_RESULT_EMPTY; 8])]
    staged: [DtlbTranslateResult; 8],
    #[state(default = 0)]
    staged_len: usize,
    #[caller]
    pub out_resp: Caller<DtlbTranslateResult, ()>,
}
impl MmuResponder {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl MmuResponder {
    #[callee]
    pub fn recv_req(&mut self, req: DtlbTranslateReq) {
        self.pending_req.push(req);
    }
    #[once]
    pub fn up_emit(&mut self) {
        let mut i = 0usize;
        while i < self.staged_len {
            let _ = self.out_resp.try_call(self.staged[i]);
            i += 1;
        }
    }
    #[commit]
    pub fn commit(&mut self) {
        // Once already emitted the staged batch this cycle.
        self.staged_len = 0;
        for req in self.pending_req.drain() {
            self.req_len += 1;
            if self.staged_len < 8 {
                self.staged[self.staged_len] = DtlbTranslateResult {
                    nack: false,
                    tag: req.tag,
                    paddr: req.vaddr,
                    fault: FAULT_NONE,
                    l1_hit: false,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                    tlb_hint: req.tlb_hint,
                    is_sq: req.is_sq,
                };
                self.staged_len += 1;
            }
        }
    }
}

// ---------------------------------------------------------------- scoreboard / coverage
type Key = (usize, usize, usize); // (tid, idx, occurrence)
#[derive(Default)]
struct Scoreboard {
    status_expected: HashMap<Key, (bool, bool)>,
    status_actual: HashMap<Key, (bool, bool)>,
    echo_expected: HashMap<Key, u64>,
    echo_actual: HashMap<Key, u64>,
    status_occ: HashMap<(usize, usize), usize>,
    echo_occ: HashMap<(usize, usize), usize>,
}
impl Scoreboard {
    fn expect_status(&mut self, tid: usize, idx: usize, occ: usize, hit: bool, data_on_time: bool) {
        assert!(self
            .status_expected
            .insert((tid, idx, occ), (hit, data_on_time))
            .is_none());
    }
    fn expect_echo(&mut self, tid: usize, idx: usize, occ: usize, data: u64) {
        assert!(self.echo_expected.insert((tid, idx, occ), data).is_none());
    }
    fn actual_status(&mut self, st: PairedLoadStatus) {
        let occ = {
            let e = self.status_occ.entry((st.tid, st.idx)).or_insert(0);
            let o = *e;
            *e += 1;
            o
        };
        assert!(
            self.status_actual
                .insert((st.tid, st.idx, occ), (st.hit, st.data_on_time))
                .is_none(),
            "duplicate status {st:?}"
        );
        assert!(
            !st.data_on_time || st.hit,
            "data_on_time without hit {st:?}"
        );
    }
    fn actual_echo(&mut self, resp: PairedLoadResp) {
        let occ = {
            let e = self.echo_occ.entry((resp.tid, resp.idx)).or_insert(0);
            let o = *e;
            *e += 1;
            o
        };
        assert!(
            self.echo_actual
                .insert((resp.tid, resp.idx, occ), resp.data)
                .is_none(),
            "duplicate echo {resp:?}"
        );
    }
    fn check(&self) {
        assert_eq!(
            self.status_expected, self.status_actual,
            "status scoreboard"
        );
        assert_eq!(self.echo_expected, self.echo_actual, "echo scoreboard");
    }
}

const OUTCOMES: &[&str] = &[
    "hit_recovery",
    "hit_fast",
    "miss_pl2",
    "fault",
    "fast_miss_late_walk",
    "nc_no_demand",
    "refusal_legacy",
    "psq_hit_echo",
    "pipeline_group",
];
struct Coverage {
    outcome: Coverpoint<String>,
    trans: Transitions,
}
impl Coverage {
    fn new() -> Self {
        let mut outcome = Coverpoint::new("paired_neighbour_outcome");
        for label in OUTCOMES {
            let l = label.to_string();
            outcome = outcome.bin(label, move |v: &String| *v == l);
        }
        outcome = outcome
            .illegal("duplicate_status", |v: &String| v == "duplicate_status")
            .illegal("duplicate_echo", |v: &String| v == "duplicate_echo")
            .illegal("data_on_time_without_hit", |v: &String| {
                v == "data_on_time_without_hit"
            });
        let mut trans = Transitions::new("paired_neighbour_transitions", OUTCOMES);
        for pair in OUTCOMES.windows(2) {
            trans = trans.transition(pair[0], pair[1]);
        }
        Coverage { outcome, trans }
    }
    fn sample(&mut self, label: &str) {
        self.outcome
            .sample(&label.to_string())
            .expect("coverage sample");
        self.trans.sample_label(label).expect("transition sample");
    }
    fn check_closed(&self) {
        assert!(
            self.outcome.unhit_labels().is_empty(),
            "{}",
            self.outcome.report_line()
        );
        assert!(
            self.trans.unhit_labels().is_empty(),
            "transitions unhit {:?}",
            self.trans.unhit_labels()
        );
    }
}

// ---------------------------------------------------------------- harness
struct Harness {
    sim: Sim,
    sub: nova::cl::lsq_v2::parent::LsqV2Minimal,
    dut: CompHandle<Dut>,
    direct: CompHandle<DirectResponder>,
    pl2: CompHandle<Pl2Responder>,
    converter: CompHandle<LegacyConverter>,
    mmu: CompHandle<MmuResponder>,
    scalar: CompHandle<ScalarSink>,
    ins_ld: Caller<ParentInsertLoadReq, ParentInsertLoadResp>,
    ex_ld: Caller<ScalarExecLoadReq, ()>,
    refill: Caller<PL2RefillPush, ()>,
    ins_st: Caller<ParentInsertStoreReq, ParentInsertStoreResp>,
    ex_sta: Caller<ScalarExecStoreAddrReq, ()>,
    ex_std: Caller<ExecStoreDataReq, ()>,
    sq: Caller<ParentSquashReq, ()>,
    id_il: ratchet::ExternalId,
    id_el: ratchet::ExternalId,
    id_rf: ratchet::ExternalId,
    id_is: ratchet::ExternalId,
    id_sta: ratchet::ExternalId,
    id_std: ratchet::ExternalId,
    id_sq: ratchet::ExternalId,
    tap_pro: TapReceiver<PairedLoadPrologue, ()>,
    tap_cont: TapReceiver<PairedLoadContinuation, ()>,
    tap_status: TapReceiver<PairedLoadStatus, ()>,
    tap_resp: TapReceiver<PairedLoadResp, ()>,
    tap_direct_req: TapReceiver<DirectDtlbReq, ()>,
    tap_direct_resp: TapReceiver<DirectDtlbResp, ()>,
    tap_wake: TapReceiver<ParentWakeupOut, ()>,
    wake_log: Vec<(u64, ParentWakeupOut)>,
    pro_log: Vec<(u64, PairedLoadPrologue)>,
    cont_log: Vec<(u64, PairedLoadContinuation)>,
    status_log: Vec<(u64, PairedLoadStatus)>,
    resp_log: Vec<(u64, PairedLoadResp)>,
    direct_req_log: Vec<(u64, DirectDtlbReq)>,
    direct_resp_log: Vec<(u64, DirectDtlbResp)>,
    board: Scoreboard,
    cov: Coverage,
    next_rob: u32,
    last_lq_pos: u64,
}

impl Harness {
    fn build() -> Self {
        let mut sim = Sim::new();
        // Responders first: their once emits before Parent router.
        let direct = sim.add_named("direct_dtlb", DirectResponder::construct());
        let pl2 = sim.add_named("pl2", Pl2Responder::construct());
        let converter = sim.add_named("legacy_conv", LegacyConverter::construct());
        let mmu = sim.add_named("mmu_resp", MmuResponder::construct());
        let scalar = sim.add_named("scalar_sink", ScalarSink::construct());
        let vec_sink = sim.add_named("vec_sink", VecRespSink::construct());
        let vrf_sink = sim.add_named("vrf_sink", VrfSink::construct());
        let viol_sink = sim.add_named("viol_sink", ViolSink::construct());
        let store_pa_sink = sim.add_named("store_pa_sink", StorePaSink::construct());
        let afault_sink = sim.add_named("afault_sink", AsyncFaultSink::construct());
        let store_resp_sink = sim.add_named("store_resp_sink", StoreRespSink::construct());
        let pl2_store_sink = sim.add_named("pl2_store_sink", Pl2StoreSink::construct());
        let ack_sink = sim.add_named("ack_sink", AckSink::construct());
        let evict_sink = sim.add_named("evict_sink", EvictSink::construct());

        let sub = LsqV2Minimal::build(&mut sim, "lsq", 7);
        let dut = sim.add_named("l1d", Dut::construct());
        let snoop_ack_sink = sim.add_named("snoop_ack_sink", SnoopAckSinkCL::construct());
        bind_l1d_snoop_ack_sink(&dut, &snoop_ack_sink);
        let spec_sink = sim.add_named("spec_sink", SpecLookupSinkCL::construct());

        {
            let mut p = sub.parent.borrow_mut();
            bind(&mut p.ext_scalar_resp, &scalar, ScalarSink::recv_ref());
            bind(&mut p.ext_vec_resp, &vec_sink, VecRespSink::recv_ref());
            bind(&mut p.ext_vrf_write, &vrf_sink, VrfSink::recv_ref());
            bind(&mut p.ext_violation, &viol_sink, ViolSink::recv_ref());
            bind(
                &mut p.ext_dcache_load_pa,
                &converter,
                LegacyConverter::recv_pa_ref(),
            );
            bind(
                &mut p.ext_dcache_store_pa,
                &store_pa_sink,
                StorePaSink::recv_ref(),
            );
            bind(
                &mut p.ext_async_fault,
                &afault_sink,
                AsyncFaultSink::recv_ref(),
            );
            // Rebind paired neighbours from the never-ready sink
            // to the real L1D + direct DTLB responder.
            bind(
                &mut p.ext_paired_prologue,
                &dut,
                Dut::lsq_dcache_paired_prologue_ref(),
            );
            bind(
                &mut p.ext_paired_continuation,
                &dut,
                Dut::lsq_dcache_paired_continuation_ref(),
            );
            bind(
                &mut p.ext_direct_dtlb_req,
                &direct,
                DirectResponder::recv_req_ref(),
            );
            bind(&mut p.ext_dtlb_req, &mmu, MmuResponder::recv_req_ref());
        }
        {
            let mut d = dut.borrow_mut();
            bind(
                &mut d.lsq_dcache_paired_status,
                &sub.parent,
                ParT::paired_status_ref(),
            );
            bind(
                &mut d.lsq_dcache_paired_load_resp,
                &sub.parent,
                ParT::paired_resp_ref(),
            );
            bind(&mut d.l1d_pl2_load_req, &pl2, Pl2Responder::recv_req_ref());
            bind(&mut d.pl2_lookup, &spec_sink, SpecLookupSinkCL::pl2_lookup_in_ref());
            bind(&mut d.pl2_resolve, &spec_sink, SpecLookupSinkCL::pl2_resolve_in_ref());
            bind(
                &mut d.lsq_dcache_load_resp,
                &converter,
                LegacyConverter::recv_resp_ref(),
            );
            bind(
                &mut d.lsq_dcache_store_resp,
                &store_resp_sink,
                StoreRespSink::recv_ref(),
            );
            bind(
                &mut d.l1d_pl2_store_req,
                &pl2_store_sink,
                Pl2StoreSink::recv_ref(),
            );
            bind(&mut d.cache_ctrl_ack, &ack_sink, AckSink::recv_ref());
            bind(&mut d.evict_notify, &evict_sink, EvictSink::recv_ref());
        }
        bind(
            &mut direct.borrow_mut().out_resp,
            &sub.parent,
            ParT::direct_dtlb_resp_ref(),
        );
        bind(
            &mut pl2.borrow_mut().out_resp,
            &dut,
            Dut::l1d_pl2_load_resp_ref(),
        );
        for lane in 0..3 {
            bind(
                &mut converter.borrow_mut().out_load[lane],
                &dut,
                Dut::lsq_dcache_load_pa_req_ref(lane),
            );
        }
        bind(
            &mut converter.borrow_mut().out_resp,
            &sub.parent,
            ParT::dcache_load_resp_ref(),
        );
        bind(
            &mut mmu.borrow_mut().out_resp,
            &sub.parent,
            ParT::dtlb_result_ref(),
        );

        let tap_pro = sim.tap(&sub.parent.borrow().ext_paired_prologue.clone(), "prologue");
        let tap_cont = sim.tap(
            &sub.parent.borrow().ext_paired_continuation.clone(),
            "continuation",
        );
        let tap_status = sim.tap(&dut.borrow().lsq_dcache_paired_status.clone(), "status");
        let tap_resp = sim.tap(
            &dut.borrow().lsq_dcache_paired_load_resp.clone(),
            "paired_resp",
        );
        let tap_direct_req = sim.tap(
            &sub.parent.borrow().ext_direct_dtlb_req.clone(),
            "direct_req",
        );
        let tap_direct_resp = sim.tap(&direct.borrow().out_resp.clone(), "direct_resp");
        let tap_wake = sim.tap(&sub.parent.borrow().ext_wakeup.clone(), "wakeup");

        let mut ins_ld: Caller<ParentInsertLoadReq, ParentInsertLoadResp> = Caller::unbound();
        let mut ex_ld: Caller<ScalarExecLoadReq, ()> = Caller::unbound();
        let mut refill: Caller<PL2RefillPush, ()> = Caller::unbound();
        let mut ins_st: Caller<ParentInsertStoreReq, ParentInsertStoreResp> =
            Caller::unbound();
        let mut ex_sta: Caller<ScalarExecStoreAddrReq, ()> = Caller::unbound();
        let mut ex_std: Caller<ExecStoreDataReq, ()> = Caller::unbound();
        let mut sq: Caller<ParentSquashReq, ()> = Caller::unbound();
        bind(&mut ins_ld, &sub.parent, ParT::insert_load_ref());
        bind(&mut ex_ld, &sub.parent, ParT::execute_load_ref());
        bind(&mut refill, &dut, Dut::pl2_refill_push_ref());
        bind(&mut ins_st, &sub.parent, ParT::insert_store_ref());
        bind(&mut ex_sta, &sub.parent, ParT::execute_store_addr_ref());
        bind(&mut ex_std, &sub.parent, ParT::execute_store_data_ref());
        bind(&mut sq, &sub.parent, ParT::ic_squash_ref());
        let id_il = sim.declare_external(&ins_ld);
        let id_el = sim.declare_external(&ex_ld);
        let id_rf = sim.declare_external(&refill);
        let id_is = sim.declare_external(&ins_st);
        let id_sta = sim.declare_external(&ex_sta);
        let id_std = sim.declare_external(&ex_std);
        let id_sq = sim.declare_external(&sq);
        sim.elaborate().expect("elaborate paired neighbour env");
        Harness {
            sim,
            sub,
            dut,
            direct,
            pl2,
            converter,
            mmu,
            scalar,
            ins_ld,
            ex_ld,
            refill,
            ins_st,
            ex_sta,
            ex_std,
            sq,
            id_il,
            id_el,
            id_rf,
            id_is,
            id_sta,
            id_std,
            id_sq,
            tap_pro,
            tap_cont,
            tap_status,
            tap_resp,
            tap_direct_req,
            tap_direct_resp,
            tap_wake,
            wake_log: Vec::new(),
            pro_log: Vec::new(),
            cont_log: Vec::new(),
            status_log: Vec::new(),
            resp_log: Vec::new(),
            direct_req_log: Vec::new(),
            direct_resp_log: Vec::new(),
            board: Scoreboard::default(),
            cov: Coverage::new(),
            next_rob: 1,
            last_lq_pos: 0,
        }
    }

    fn drain_taps(&mut self) {
        for ev in self.tap_pro.drain() {
            self.pro_log.push((ev.cycle, ev.args));
        }
        for ev in self.tap_cont.drain() {
            self.cont_log.push((ev.cycle, ev.args));
        }
        for ev in self.tap_status.drain() {
            self.board.actual_status(ev.args);
            self.status_log.push((ev.cycle, ev.args));
        }
        for ev in self.tap_resp.drain() {
            self.board.actual_echo(ev.args);
            self.resp_log.push((ev.cycle, ev.args));
        }
        for ev in self.tap_direct_req.drain() {
            self.direct_req_log.push((ev.cycle, ev.args));
        }
        for ev in self.tap_direct_resp.drain() {
            self.direct_resp_log.push((ev.cycle, ev.args));
        }
        for ev in self.tap_wake.drain() {
            self.wake_log.push((ev.cycle, ev.args));
        }
    }
    fn tick(&mut self) {
        self.sim.tick();
        self.drain_taps();
    }
    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.tick();
        }
    }
    fn refill_line(&mut self, line: u64) {
        let (id, refill) = (self.id_rf, &mut self.refill);
        self.sim.tick_parts(&mut [(id, &mut || {
            refill.call(PL2RefillPush {
                space: 0,
                line_addr: line,
                line_data: line_seed(line),
            })
        })]);
        self.drain_taps();
        self.ticks(3);
        assert!(
            self.dut.borrow().peek_line(line).is_some(),
            "line {line:#x} resident"
        );
    }
    fn program(&mut self, plan: Plan) {
        self.direct.borrow_mut().program(plan);
    }
    /// Insert + execute one scalar load; returns (rob, lq_idx).
    fn issue_load(&mut self, vaddr: u64) -> (u32, u32) {
        self.issue_load_snap(vaddr, 0)
    }
    fn issue_load_snap(&mut self, vaddr: u64, sq_snap: u32) -> (u32, u32) {
        let rob = self.next_rob;
        self.next_rob += 1;
        let mut lq_idx = 0u32;
        let mut lq_pos = 0u64;
        {
            let (id, ins) = (self.id_il, &mut self.ins_ld);
            self.sim.tick_parts(&mut [(id, &mut || {
                let r = ins.call(ParentInsertLoadReq {
                    tid: 0,
                    seqnum: ProbeVal::new(rob as u64),
                    pc: 0x8000_0000 + (rob as u64) * 4,
                    rob_idx: rob,
                    sre_id: rob,
                    mem_size: 4,
                    dest_phys_reg: 10 + rob as usize,
                    ..ParentInsertLoadReq::default()
                });
                assert!(r.accepted, "insert load rob {rob}");
                lq_idx = r.lq_idx;
                lq_pos = r.lq_pos;
            })]);
            self.drain_taps();
        }
        self.last_lq_pos = lq_pos;
        {
            let (id, ex) = (self.id_el, &mut self.ex_ld);
            self.sim.tick_parts(&mut [(id, &mut || {
                ex.call(ScalarExecLoadReq {
                    valid: true,
                    tid: 0,
                    rob_idx: rob,
                    sre_id: rob,
                    pc: 0x8000_0000 + (rob as u64) * 4,
                    lq_idx,
                    lq_pos,
                    sq_snap,
                    vaddr,
                    size: 4,
                    dest_phys_reg: 10 + rob as usize,
                    ..SCALAR_EXEC_LOAD_EMPTY
                })
            })]);
            self.drain_taps();
        }
        (rob, lq_idx)
    }
    /// One tick carrying a squash that includes the load at
    /// (`rob`, `lq_pos`): the external call is scheduled before
    /// Parent's router, so a direct-DTLB result emitted in the
    /// same tick meets the squash on the C1 edge.
    fn squash_load_tick(&mut self, rob: u32, lq_pos: u64) {
        let (id, sq) = (self.id_sq, &mut self.sq);
        self.sim.tick_parts(&mut [(id, &mut || {
            sq.call(ParentSquashReq {
                tid: 0,
                boundary_rob_idx: rob,
                vsq_snap_pos: 0,
                lq_snap_pos: lq_pos,
                include_inst: true,
            })
        })]);
        self.drain_taps();
    }
    /// Insert + execute one scalar store; returns its vsq_id.
    /// The store stays uncommitted in PSQ so a younger load's
    /// forward query through Parent must hit it.
    fn issue_store(&mut self, vaddr: u64, data: u64) -> u32 {
        let rob = self.next_rob;
        self.next_rob += 1;
        let mut vsq_id = 0u32;
        let mut vsq_pos = 0u64;
        {
            let (id, ins) = (self.id_is, &mut self.ins_st);
            self.sim.tick_parts(&mut [(id, &mut || {
                let r = ins.call(ParentInsertStoreReq {
                    tid: 0,
                    seqnum: ProbeVal::new(rob as u64),
                    pc: 0x8000_0000 + (rob as u64) * 4,
                    rob_idx: rob,
                    mem_size: 4,
                    ..ParentInsertStoreReq::default()
                });
                assert!(r.accepted, "insert store rob {rob}");
                vsq_id = r.vsq_id;
                vsq_pos = r.vsq_pos;
            })]);
            self.drain_taps();
        }
        {
            let (id, sta) = (self.id_sta, &mut self.ex_sta);
            self.sim.tick_parts(&mut [(id, &mut || {
                sta.call(ScalarExecStoreAddrReq {
                    valid: true,
                    tid: 0,
                    vsq_id,
                    vsq_pos,
                    vaddr,
                    size: 4,
                    rob_idx: rob,
                    pc: 0x8000_0000 + (rob as u64) * 4,
                    ..SCALAR_EXEC_STORE_ADDR_EMPTY
                })
            })]);
            self.drain_taps();
        }
        {
            let (id, std) = (self.id_std, &mut self.ex_std);
            self.sim.tick_parts(&mut [(id, &mut || {
                std.call(ExecStoreDataReq {
                    valid: true,
                    tid: 0,
                    vsq_id,
                    vsq_pos,
                    scalar_data: data,
                    ..EXEC_STORE_DATA_EMPTY
                })
            })]);
            self.drain_taps();
        }
        self.ticks(12);
        vsq_id
    }
    fn scalar_of(&self, rob: u32) -> Option<ParentScalarRespOut> {
        let s = self.scalar.borrow();
        (0..s.len).map(|i| s.log[i]).find(|r| r.rob_idx == rob)
    }
    fn wait_scalar(&mut self, rob: u32) -> ParentScalarRespOut {
        for _ in 0..300 {
            if let Some(r) = self.scalar_of(rob) {
                return r;
            }
            self.tick();
        }
        panic!(
            "timeout waiting scalar rob {rob}; acct {:?}",
            self.sub.parent.borrow().paired_acct
        );
    }
    fn acct(&self) -> nova::cl::lsq_v2::parent::PairedAccounting {
        self.sub.parent.borrow().paired_acct
    }
    fn wait_acct_closed(&mut self) {
        for _ in 0..300 {
            if self.acct().txns.iter().all(|t| !t.valid) {
                return;
            }
            self.tick();
        }
        panic!("paired txns never closed: {:?}", self.acct());
    }
}

fn hit_plan(vaddr: u64) -> Plan {
    Plan {
        valid: true,
        outcome: DIRECT_DTLB_HIT,
        vaddr,
        paddr: vaddr,
        memory_type: MEM_TYPE_CACHEABLE,
        ..PLAN_EMPTY
    }
}

#[test]
fn paired_neighbour_directed_closure() {
    let mut h = Harness::build();
    h.ticks(2);
    for line in [0x2000u64, 0x2040, 0x2080] {
        h.refill_line(line);
    }

    // 1. Hit, recovery return (no prediction yet).
    h.program(hit_plan(0x2000));
    let (rob, lq) = h.issue_load(0x2000);
    h.board.expect_status(0, lq as usize, 0, true, false);
    h.board
        .expect_echo(0, lq as usize, 0, extract(0x2000, 0, 4));
    let r = h.wait_scalar(rob);
    assert_eq!(r.data, extract(0x2000, 0, 4));
    assert!(!r.fault.fault_valid);
    h.wait_acct_closed();
    assert_eq!(h.pro_log.len(), 1);
    assert_eq!(h.direct_req_log.len(), 1);
    assert_eq!(h.cont_log.len(), 1);
    assert_eq!(h.cont_log[0].0, h.pro_log[0].0 + 1, "continuation at C1");
    assert_eq!(h.status_log[0].0, h.pro_log[0].0 + 3, "status at C3");
    assert_eq!(h.pl2.borrow().len, 0, "hit must not reach PL2");
    assert_eq!(
        h.converter.borrow().pa_len,
        0,
        "paired demand suppresses independent PA"
    );
    h.cov.sample("hit_recovery");

    // 2. Hit, fast return (predictor trained).
    h.program(hit_plan(0x2000));
    let (rob, lq) = h.issue_load(0x2000);
    h.board.expect_status(0, lq as usize, 0, true, true);
    h.board
        .expect_echo(0, lq as usize, 0, extract(0x2000, 0, 4));
    let r = h.wait_scalar(rob);
    assert_eq!(r.data, extract(0x2000, 0, 4));
    h.wait_acct_closed();
    h.cov.sample("hit_fast");

    // 3. Cacheable miss: PL2 demand, status miss, one echo.
    h.program(hit_plan(0x4040));
    let (rob, lq) = h.issue_load(0x4040);
    h.board.expect_status(0, lq as usize, 0, false, false);
    h.board
        .expect_echo(0, lq as usize, 0, extract(0x4040, 0, 4));
    let r = h.wait_scalar(rob);
    assert_eq!(r.data, extract(0x4040, 0, 4));
    h.wait_acct_closed();
    assert_eq!(h.pl2.borrow().len, 1);
    assert!(h.pl2.borrow().log[0].want_refill);
    h.cov.sample("miss_pl2");

    // 4. Direct fault: cancelled continuation, status only.
    h.program(Plan {
        valid: true,
        outcome: DIRECT_DTLB_FAULT,
        vaddr: 0x3000,
        fault_code: 13,
        ..PLAN_EMPTY
    });
    let (rob, lq) = h.issue_load(0x3000);
    h.board.expect_status(0, lq as usize, 0, false, false);
    let r = h.wait_scalar(rob);
    assert!(
        r.fault.fault_valid && r.fault.fault_code == 13,
        "fault resp {r:?}"
    );
    h.wait_acct_closed();
    assert_eq!(h.pl2.borrow().len, 1, "fault must not reach PL2");
    h.cov.sample("fault");

    // 5. Fast miss + late walk: replay C_TM, walk wakes LRQ,
    // reissue pairs again and hits. Late result never drives
    // a continuation.
    let cont_before = h.cont_log.len();
    h.program(Plan {
        valid: true,
        outcome: DIRECT_DTLB_FAST_MISS,
        vaddr: 0x2080,
        walk_outcome: DIRECT_DTLB_HIT,
        walk_paddr: 0x2080,
        walk_memory_type: MEM_TYPE_CACHEABLE,
        walk_delay: 8,
        ..PLAN_EMPTY
    });
    h.program(hit_plan(0x2080));
    let (rob, lq) = h.issue_load(0x2080);
    h.board.expect_status(0, lq as usize, 0, false, false);
    h.board.expect_status(0, lq as usize, 1, true, false);
    h.board
        .expect_echo(0, lq as usize, 0, extract(0x2080, 0, 4));
    let r = h.wait_scalar(rob);
    assert_eq!(r.data, extract(0x2080, 0, 4));
    h.wait_acct_closed();
    assert_eq!(h.acct().late_walk, 1);
    assert_eq!(
        h.cont_log.len(),
        cont_before + 2,
        "cancel + hit continuations only"
    );
    assert!(
        !h.cont_log[cont_before].1.pa_valid,
        "fast-miss continuation cancelled"
    );
    assert!(h.cont_log[cont_before + 1].1.pa_valid);
    h.cov.sample("fast_miss_late_walk");

    // 6. NC hit: no paired demand/echo, independent PA read.
    let pa_before = h.converter.borrow().pa_len;
    let pl2_before = h.pl2.borrow().len;
    h.program(Plan {
        valid: true,
        outcome: DIRECT_DTLB_HIT,
        vaddr: 0x5000,
        paddr: 0x5000,
        memory_type: MEM_TYPE_NC,
        ..PLAN_EMPTY
    });
    let (rob, lq) = h.issue_load(0x5000);
    h.board.expect_status(0, lq as usize, 0, false, false);
    let r = h.wait_scalar(rob);
    assert_eq!(r.data, extract(0x5000, 0, 4));
    h.wait_acct_closed();
    assert_eq!(
        h.converter.borrow().pa_len,
        pa_before + 1,
        "NC independent PA"
    );
    assert_eq!(h.pl2.borrow().len, pl2_before + 1);
    assert!(
        !h.pl2.borrow().log[pl2_before].want_refill,
        "NC forwards want_refill=0"
    );
    h.cov.sample("nc_no_demand");

    // 7. Refusal: direct lane not ready -> no prologue, no
    // direct request, no status/echo; legacy path completes.
    let (pro_b, dir_b, cont_b, st_b, resp_b) = (
        h.pro_log.len(),
        h.direct_req_log.len(),
        h.cont_log.len(),
        h.status_log.len(),
        h.resp_log.len(),
    );
    let mmu_b = h.mmu.borrow().req_len;
    h.direct.borrow_mut().stall = true;
    let (rob, _lq) = h.issue_load(0x2000);
    let r = h.wait_scalar(rob);
    assert_eq!(r.data, extract(0x2000, 0, 4));
    h.ticks(4);
    h.direct.borrow_mut().stall = false;
    assert_eq!(h.pro_log.len(), pro_b, "refusal creates no prologue");
    assert_eq!(
        h.direct_req_log.len(),
        dir_b,
        "refusal creates no direct request"
    );
    assert_eq!(h.cont_log.len(), cont_b);
    assert_eq!(h.status_log.len(), st_b, "refusal owes no status");
    assert_eq!(h.resp_log.len(), resp_b, "refusal owes no echo");
    assert!(h.mmu.borrow().req_len > mmu_b, "legacy direct-lane fallback");
    assert!(h.acct().refused >= 1);
    h.cov.sample("refusal_legacy");

    // 8. PSQ forward hit (real store in PSQ, query wired
    // through Parent) wins while paired echo is in flight;
    // echo still lands exactly once, no second completion.
    let vsq_id = h.issue_store(0x6000, 0xAABB_CCDD);
    h.pl2.borrow_mut().delay = 12;
    h.program(hit_plan(0x6000));
    let (rob, lq) = h.issue_load_snap(0x6000, vsq_id.wrapping_add(1));
    h.board.expect_status(0, lq as usize, 0, false, false);
    h.board
        .expect_echo(0, lq as usize, 0, extract(0x6000, 0, 4));
    let scalar_before = h.scalar.borrow().len;
    let r = h.wait_scalar(rob);
    assert_eq!(r.data, 0xAABB_CCDD, "forward data wins");
    h.wait_acct_closed();
    h.ticks(4);
    assert_eq!(
        h.scalar.borrow().len,
        scalar_before + 1,
        "echo must not re-complete"
    );
    h.pl2.borrow_mut().delay = 0;
    h.cov.sample("psq_hit_echo");

    // 9. Three-lane group, miss between hits, one joint cycle.
    let pro_b = h.pro_log.len();
    let mut robs = [0u32; 3];
    let mut lqs = [0u32; 3];
    let addrs = [0x2000u64, 0x6080, 0x2040];
    for (i, addr) in addrs.iter().enumerate() {
        h.program(hit_plan(*addr));
        let rob = h.next_rob;
        h.next_rob += 1;
        robs[i] = rob;
        let mut lq_idx = 0u32;
        let (id, ins) = (h.id_il, &mut h.ins_ld);
        h.sim.tick_parts(&mut [(id, &mut || {
            let r = ins.call(ParentInsertLoadReq {
                tid: 0,
                seqnum: ProbeVal::new(rob as u64),
                pc: 0x8000_0000 + (rob as u64) * 4,
                rob_idx: rob,
                sre_id: rob,
                mem_size: 4,
                dest_phys_reg: 10 + rob as usize,
                ..ParentInsertLoadReq::default()
            });
            assert!(r.accepted);
            lq_idx = r.lq_idx;
        })]);
        h.drain_taps();
        lqs[i] = lq_idx;
        h.board.expect_status(0, lq_idx as usize, 0, i != 1, i == 0);
        h.board
            .expect_echo(0, lq_idx as usize, 0, extract(*addr, 0, 4));
    }
    // Execute all three in one cycle (lanes 0,1,2).
    {
        let (id, ex) = (h.id_el, &mut h.ex_ld);
        let reqs: Vec<ScalarExecLoadReq> = (0..3)
            .map(|i| ScalarExecLoadReq {
                valid: true,
                tid: 0,
                rob_idx: robs[i],
                sre_id: robs[i],
                pc: 0x8000_0000 + (robs[i] as u64) * 4,
                lq_idx: lqs[i],
                lq_pos: lqs[i] as u64,
                vaddr: addrs[i],
                size: 4,
                dest_phys_reg: 10 + robs[i] as usize,
                ..SCALAR_EXEC_LOAD_EMPTY
            })
            .collect();
        h.sim.tick_parts(&mut [(id, &mut || {
            for req in &reqs {
                ex.call(*req);
            }
        })]);
        h.drain_taps();
    }
    for (i, rob) in robs.iter().enumerate() {
        let r = h.wait_scalar(*rob);
        assert_eq!(r.data, extract(addrs[i], 0, 4), "group lane {i}");
    }
    h.wait_acct_closed();
    let group = &h.pro_log[pro_b..];
    assert_eq!(group.len(), 3, "three prologues");
    assert!(
        group.iter().all(|(c, _)| *c == group[0].0),
        "joint group one cycle: {group:?}"
    );
    let mut lanes: Vec<usize> = group.iter().map(|(_, p)| p.lane).collect();
    lanes.sort_unstable();
    assert_eq!(lanes, vec![0, 1, 2]);
    h.cov.sample("pipeline_group");

    h.ticks(6);
    h.board.check();
    h.cov.check_closed();
    let acct = h.acct();
    assert_eq!(
        acct.duplicate_dropped, 0,
        "no duplicate obligations: {acct:?}"
    );
    assert_eq!(acct.deadline_miss, 0);
    assert_eq!(acct.status_seen, h.status_log.len());
    assert_eq!(
        acct.echo_landed,
        h.resp_log.len() + 1,
        "paired echoes + NC independent echo"
    );
}

/// Slice A: `data_on_time` wakeup correction (LoadUnit 3.8) and
/// PSQ forward-query wiring through Parent (W3). Blind early pop
/// fires for every paired load; a not-on-time C3 status NACKs
/// it, an on-time status leaves it standing. Every s2 query
/// issued through Parent gets exactly one delivered response.
#[test]
fn wakeup_correction_and_psq_query_wiring() {
    let mut h = Harness::build();
    h.ticks(2);
    h.refill_line(0x2000);

    let wakes_for = |h: &Harness, rob: u32| -> Vec<u8> {
        h.wake_log
            .iter()
            .filter(|(_, w)| w.rob_idx == rob)
            .map(|(_, w)| w.kind)
            .collect()
    };

    // Recovery hit: data not on time -> early, then NACK.
    h.program(hit_plan(0x2000));
    let (rob1, lq1) = h.issue_load(0x2000);
    h.board.expect_status(0, lq1 as usize, 0, true, false);
    h.board
        .expect_echo(0, lq1 as usize, 0, extract(0x2000, 0, 4));
    let r = h.wait_scalar(rob1);
    assert_eq!(r.data, extract(0x2000, 0, 4));
    h.wait_acct_closed();
    assert_eq!(wakes_for(&h, rob1), vec![WAKE_EARLY, WAKE_NACK]);

    // Fast hit: data on time -> early stands, no NACK.
    h.program(hit_plan(0x2000));
    let (rob2, lq2) = h.issue_load(0x2000);
    h.board.expect_status(0, lq2 as usize, 0, true, true);
    h.board
        .expect_echo(0, lq2 as usize, 0, extract(0x2000, 0, 4));
    let r = h.wait_scalar(rob2);
    assert_eq!(r.data, extract(0x2000, 0, 4));
    h.wait_acct_closed();
    assert_eq!(wakes_for(&h, rob2), vec![WAKE_EARLY]);

    // Miss: status hit=0, data_on_time=0 -> early, then NACK.
    h.program(hit_plan(0x4040));
    let (rob3, lq3) = h.issue_load(0x4040);
    h.board.expect_status(0, lq3 as usize, 0, false, false);
    h.board
        .expect_echo(0, lq3 as usize, 0, extract(0x4040, 0, 4));
    let r = h.wait_scalar(rob3);
    assert_eq!(r.data, extract(0x4040, 0, 4));
    h.wait_acct_closed();
    assert_eq!(wakes_for(&h, rob3), vec![WAKE_EARLY, WAKE_NACK]);

    // PSQ query wiring: one query per paired pass above, each
    // answered exactly once through Parent.
    let acct = h.acct();
    assert_eq!(acct.fwd_queries, 3, "s2 PSQ queries through Parent");
    assert_eq!(acct.fwd_resps, 3, "PSQ responses delivered to s3");
    assert_eq!(acct.wake_early, 3);
    assert_eq!(acct.wake_nack, 2);
    h.board.check();
}

/// LoadUnit 3.8 invariant: a younger on-time paired load
/// behind an older same-lane load whose s3 fate is still
/// parked (L1 miss) cannot complete at the blind-pop promise,
/// so its early pop must not stand un-NACKed: consumers read
/// operands unconditionally at early + ISS_LAT + 1.
#[test]
fn wakeup_younger_hit_behind_older_miss_same_lane_no_standing_early() {
    let mut h = Harness::build();
    h.ticks(2);
    h.refill_line(0x2000);
    // Train the fast-return prediction.
    h.program(hit_plan(0x2000));
    let (rob0, lq0) = h.issue_load(0x2000);
    h.board.expect_status(0, lq0 as usize, 0, true, false);
    h.board
        .expect_echo(0, lq0 as usize, 0, extract(0x2000, 0, 4));
    let _ = h.wait_scalar(rob0);
    h.wait_acct_closed();

    // Older miss parks its lane at s3; younger hit issues
    // behind it on the same lane while the miss is in flight.
    h.pl2.borrow_mut().delay = 20;
    h.program(hit_plan(0x4040));
    let (rob_old, lq_old) = h.issue_load(0x4040);
    h.board.expect_status(0, lq_old as usize, 0, false, false);
    h.board
        .expect_echo(0, lq_old as usize, 0, extract(0x4040, 0, 4));
    h.ticks(4);
    h.program(hit_plan(0x2000));
    let (rob_y, lq_y) = h.issue_load(0x2000);
    h.board.expect_status(0, lq_y as usize, 0, true, true);
    h.board
        .expect_echo(0, lq_y as usize, 0, extract(0x2000, 0, 4));
    let r = h.wait_scalar(rob_y);
    assert_eq!(r.data, extract(0x2000, 0, 4));
    let _ = h.wait_scalar(rob_old);
    h.wait_acct_closed();
    let wakes_y: Vec<u8> = h
        .wake_log
        .iter()
        .filter(|(_, w)| w.rob_idx == rob_y)
        .map(|(_, w)| w.kind)
        .collect();
    assert!(
        wakes_y.is_empty() || wakes_y == vec![WAKE_EARLY, WAKE_NACK],
        "younger hit behind older same-lane miss left a standing early pop: {wakes_y:?} wakes={:?} pro={:?} status={:?} resp={:?}",
        h.wake_log
            .iter()
            .map(|(c, w)| (*c, w.rob_idx, w.kind))
            .collect::<Vec<_>>(),
        h.pro_log
            .iter()
            .map(|(c, p)| (*c, p.lane, p.idx))
            .collect::<Vec<_>>(),
        h.status_log
            .iter()
            .map(|(c, st)| (*c, st.lane, st.idx, st.hit, st.data_on_time))
            .collect::<Vec<_>>(),
        h.resp_log
            .iter()
            .map(|(c, r)| (*c, r.lane, r.idx))
            .collect::<Vec<_>>()
    );
    h.board.check();
}

/// ADR-0010 / L1DCache section 3.3: a squash through the C1
/// edge wins over a direct-DTLB hit. The continuation carries
/// `pa_valid = 0`, no demand and no data echo are owed, and no
/// independent PA read or replay resurrects the killed load;
/// the C3 status (`hit = 0`) and the translation-landed
/// accounting still land exactly once.
#[test]
fn paired_same_edge_squash_cancels_c1_hit() {
    let mut h = Harness::build();
    h.ticks(2);
    h.refill_line(0x2000);

    h.program(hit_plan(0x2000));
    let (rob, lq) = h.issue_load(0x2000);
    let lq_pos = h.last_lq_pos;
    h.board.expect_status(0, lq as usize, 0, false, false);

    // Advance to the C0 joint issue, then squash in the C1
    // cycle itself, the tick the direct hit is emitted.
    for _ in 0..32 {
        if !h.pro_log.is_empty() {
            break;
        }
        h.tick();
    }
    assert_eq!(h.pro_log.len(), 1, "prologue issued");
    assert_eq!(h.direct_req_log.len(), 1, "direct request issued");
    assert!(h.cont_log.is_empty(), "continuation not yet due");
    h.squash_load_tick(rob, lq_pos);

    assert_eq!(h.direct_resp_log.len(), 1);
    assert_eq!(
        h.direct_resp_log[0].1.outcome, DIRECT_DTLB_HIT,
        "translation hit on the squash edge"
    );
    assert_eq!(h.cont_log.len(), 1, "exactly one continuation");
    assert_eq!(h.cont_log[0].0, h.pro_log[0].0 + 1, "continuation at C1");
    assert_eq!(
        h.cont_log[0].0, h.direct_resp_log[0].0,
        "squash, hit and continuation share the C1 cycle"
    );
    assert!(!h.cont_log[0].1.pa_valid, "same-edge squash clears pa_valid");

    // One more tick commits the C1 accounting: cancelled, no
    // demand, no echo owed, translation landed.
    h.tick();
    let acct = h.acct();
    assert_eq!(acct.squash_cancelled, 1, "squash-cancelled count");
    let txn = acct
        .txns
        .iter()
        .find(|t| t.valid)
        .expect("paired txn still open for the owed status");
    assert!(!txn.demand, "no demand created");
    assert!(!txn.echo_owed, "no data echo owed");
    assert!(txn.tlb_landed, "translation landed accounting kept");

    // Status still owed exactly once at C3, hit = 0; then the
    // key closes with no echo, no PL2 demand, no independent
    // PA read and no scalar completion for the killed load.
    h.wait_acct_closed();
    h.ticks(6);
    assert_eq!(h.status_log.len(), 1, "exactly one status");
    assert_eq!(h.status_log[0].0, h.pro_log[0].0 + 3, "status at C3");
    assert!(!h.status_log[0].1.hit, "status hit = 0");
    assert!(!h.status_log[0].1.data_on_time);
    assert!(h.resp_log.is_empty(), "no data echo");
    assert_eq!(h.pl2.borrow().len, 0, "cancelled hit must not reach PL2");
    assert_eq!(
        h.converter.borrow().pa_len,
        0,
        "killed load issues no independent PA read"
    );
    assert!(h.scalar_of(rob).is_none(), "killed load never completes");
    let acct = h.acct();
    assert_eq!(acct.status_seen, 1);
    assert_eq!(acct.echo_landed, 0);
    assert_eq!(acct.duplicate_dropped, 0, "no duplicate obligations");
    h.board.check();
}
