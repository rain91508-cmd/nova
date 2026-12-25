//! DTLBProbe: DTLB translation + VIPT speculative L1 D-Cache probe sub-block,
//! converted from `dtlb_probe_cl.py`.
//!
//! Manages in-flight DTLB translations and speculative L1 probes in parallel.
//! Sends VA to DTLB and L1 together (capped by `DCACHE_READ_PORTS` outstanding
//! probes), routes PA for L1 tag comparison on DTLB hit, or cancels the parked
//! L1 probe (ADR 0059) on DTLB fault / miss-recovery.
//!
//! Timing:
//! - Input callees (`translate_req`, `dtlb_resp`, `dcache_va_probe_resp`,
//!   `epoch_bump`) are `vis = bypass`, so `up_process` (`#[once]`) consumes
//!   them in the same cycle and emits `dtlb_req`, `dcache_va_probe_req`,
//!   `dcache_va_probe_pa`, and `dcache_va_probe_cancel` combinationally.
//! - `translate_result` is emitted from a registered 1-cycle output queue
//!   (`up_fire_result`), breaking the bidirectional cycle with `LSQParent`
//!   and keeping `up_process` and `up_fire_result` order-free.
//! - Completed in-flight entries (`result_sent == true`) are retired at the
//!   start of the next cycle's `up_process` (matching PyMTL3's observable
//!   post-tick state without shallow-list aliasing).

use crate::cl::params::{DCACHE_READ_PORTS, DTLB_PORTS, LQ_SIZE, MAX_THREADS, SQ_SIZE};
use crate::cl::types::{
    FaultInfo, VAProbeCancel, VAProbePA, VAProbeReq, VAProbeResp, VMContext, FAULT_NONE,
    VM_CONTEXT_M_BARE,
};
use ratchet::{cl_component, cl_impl, Caller, ClTrace, Next, PendingBatch};

/// Queued `translate_req` payload.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct TranslateReq {
    pub tag: usize,
    pub vaddr: u64,
    pub tid: usize,
    pub is_load: bool,
    pub force_virt: bool,
    pub ident: usize,
    pub era: Option<u64>,
}

pub const TRANSLATE_REQ_EMPTY: TranslateReq = TranslateReq {
    tag: 0,
    vaddr: 0,
    tid: 0,
    is_load: false,
    force_virt: false,
    ident: 0,
    era: None,
};

/// Outbound DTLB request carrying self-contained VM context + capture token/era.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct DtlbReq {
    pub tag: usize,
    pub vaddr: u64,
    pub tid: usize,
    pub is_load: bool,
    pub ctx: VMContext,
    pub token: u64,
    pub era: u64,
}

/// Inbound DTLB response payload.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct DtlbResp {
    pub tag: usize,
    pub paddr: u64,
    pub fault: FaultInfo,
    pub miss: bool,
    pub epoch: u64,
    pub hint: u64,
}

pub const DTLB_RESP_EMPTY: DtlbResp = DtlbResp {
    tag: 0,
    paddr: 0,
    fault: FAULT_NONE,
    miss: false,
    epoch: 0,
    hint: 0,
};

pub const VA_PROBE_RESP_EMPTY: VAProbeResp = VAProbeResp {
    tag: 0,
    hit: false,
    data: 0,
};

/// Outbound `translate_result` payload delivered to parent LSQ.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct DtlbProbeResult {
    pub tag: usize,
    pub paddr: u64,
    pub fault: FaultInfo,
    pub l1_hit: bool,
    pub l1_data: u64,
    pub epoch: u64,
    pub hint: u64,
    pub stale_epoch: bool,
    pub capture_stale: bool,
}

pub const DTLB_PROBE_RESULT_EMPTY: DtlbProbeResult = DtlbProbeResult {
    tag: 0,
    paddr: 0,
    fault: FAULT_NONE,
    l1_hit: false,
    l1_data: 0,
    epoch: 0,
    hint: 0,
    stale_epoch: false,
    capture_stale: false,
};

/// Per-tag in-flight translation/probe tracking entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct DtlbProbeEntry {
    pub active: bool,
    pub vaddr: u64,
    pub tid: usize,
    pub is_load: bool,
    pub l1_probed: bool,
    pub l1_hit: bool,
    pub l1_data: u64,
    pub paddr: u64,
    pub fault: u64,
    pub dtlb_done: bool,
    pub result_sent: bool,
    pub l1_cancelled: bool,
    pub ident: usize,
    pub req_era: u64,
    pub resp_epoch: u64,
    pub resp_hint: u64,
    pub resp_stale_epoch: bool,
    pub resp_capture_stale: bool,
}

pub const DTLB_PROBE_ENTRY_EMPTY: DtlbProbeEntry = DtlbProbeEntry {
    active: false,
    vaddr: 0,
    tid: 0,
    is_load: true,
    l1_probed: false,
    l1_hit: false,
    l1_data: 0,
    paddr: 0,
    fault: 0,
    dtlb_done: false,
    result_sent: false,
    l1_cancelled: false,
    ident: 0,
    req_era: 0,
    resp_epoch: 0,
    resp_hint: 0,
    resp_stale_epoch: false,
    resp_capture_stale: false,
};

/// Compute ADR 0022 tag space size: `4 * max(lq_size, sq_size)`.
pub const fn max_tags_for(lq_size: usize, sq_size: usize) -> usize {
    4 * if lq_size > sq_size { lq_size } else { sq_size }
}

#[cl_component]
pub struct DTLBProbe<
    const MAX_TAGS: usize = { max_tags_for(LQ_SIZE, SQ_SIZE) },
    const NUM_THREADS: usize = MAX_THREADS,
    const PORTS: usize = DTLB_PORTS,
    const DCACHE_RD_PORTS: usize = DCACHE_READ_PORTS,
    const Q_CAP: usize = 32,
> {
    #[state(default = [DTLB_PROBE_ENTRY_EMPTY; MAX_TAGS])]
    pub in_flight: [DtlbProbeEntry; MAX_TAGS],
    #[next]
    pub in_flight_next: Next<[DtlbProbeEntry; MAX_TAGS]>,

    /// Per-thread translation-epoch counter (starts at 1; 0 = unstamped).
    #[state(default = [1; NUM_THREADS])]
    pub trans_epoch: [u64; NUM_THREADS],
    #[next]
    trans_epoch_next: Next<[u64; NUM_THREADS]>,

    // Carried-over unserved input queues (when arrivals exceed PORTS or
    // probe-track cap).
    #[state(default = [TRANSLATE_REQ_EMPTY; Q_CAP])]
    req_q: [TranslateReq; Q_CAP],
    #[state(default = 0)]
    req_q_len: usize,
    #[next]
    req_q_next: Next<[TranslateReq; Q_CAP]>,
    #[next]
    req_q_len_next: Next<usize>,

    #[state(default = [DTLB_RESP_EMPTY; Q_CAP])]
    dtlb_resp_q: [DtlbResp; Q_CAP],
    #[state(default = 0)]
    dtlb_resp_q_len: usize,
    #[next]
    dtlb_resp_q_next: Next<[DtlbResp; Q_CAP]>,
    #[next]
    dtlb_resp_q_len_next: Next<usize>,

    #[state(default = [VA_PROBE_RESP_EMPTY; Q_CAP])]
    l1_resp_q: [VAProbeResp; Q_CAP],
    #[state(default = 0)]
    l1_resp_q_len: usize,
    #[next]
    l1_resp_q_next: Next<[VAProbeResp; Q_CAP]>,
    #[next]
    l1_resp_q_len_next: Next<usize>,

    // Registered translate_result output queue.
    #[state(default = [DTLB_PROBE_RESULT_EMPTY; Q_CAP])]
    result_q: [DtlbProbeResult; Q_CAP],
    #[state(default = 0)]
    result_q_len: usize,
    #[pending]
    result_push: PendingBatch<DtlbProbeResult, Q_CAP>,
    #[next]
    fire_count_next: Next<usize>,

    // Same-cycle bypass input batches.
    #[pending(vis = bypass)]
    req_in: PendingBatch<TranslateReq, Q_CAP>,
    #[pending(vis = bypass)]
    dtlb_resp_in: PendingBatch<DtlbResp, Q_CAP>,
    #[pending(vis = bypass)]
    l1_resp_in: PendingBatch<VAProbeResp, Q_CAP>,
    #[pending(vis = bypass)]
    epoch_bump_in: PendingBatch<usize, Q_CAP>,

    // Caller outputs.
    #[caller]
    pub dtlb_req: Caller<DtlbReq, ()>,
    #[caller]
    pub dcache_va_probe_req: Caller<VAProbeReq, ()>,
    #[caller]
    pub dcache_va_probe_pa: Caller<VAProbePA, ()>,
    #[caller]
    pub dcache_va_probe_cancel: Caller<VAProbeCancel, ()>,
    #[caller]
    pub translate_result: Caller<DtlbProbeResult, ()>,
    #[caller]
    pub vm_context_read: Caller<usize, VMContext>,

    // Construct-time metadata.
    pub lq_size: usize,
    pub sq_size: usize,
}

impl<
        const MAX_TAGS: usize,
        const NUM_THREADS: usize,
        const PORTS: usize,
        const DCACHE_RD_PORTS: usize,
        const Q_CAP: usize,
    > DTLBProbe<MAX_TAGS, NUM_THREADS, PORTS, DCACHE_RD_PORTS, Q_CAP>
{
    pub fn construct(lq_size: usize, sq_size: usize) -> Self {
        assert_eq!(
            MAX_TAGS,
            max_tags_for(lq_size, sq_size),
            "MAX_TAGS must equal 4 * max(lq_size, sq_size)"
        );
        Self::cl_new(lq_size, sq_size)
    }
}

#[cl_impl]
impl<
        const MAX_TAGS: usize,
        const NUM_THREADS: usize,
        const PORTS: usize,
        const DCACHE_RD_PORTS: usize,
        const Q_CAP: usize,
    > DTLBProbe<MAX_TAGS, NUM_THREADS, PORTS, DCACHE_RD_PORTS, Q_CAP>
{
    #[callee(vis = bypass)]
    pub fn translate_req(&mut self, req: TranslateReq) {
        self.req_in.push(req);
    }

    #[callee(vis = bypass)]
    pub fn epoch_bump(&mut self, tid: usize) {
        self.epoch_bump_in.push(tid);
    }

    #[callee(vis = bypass)]
    pub fn dtlb_resp(&mut self, resp: DtlbResp) {
        self.dtlb_resp_in.push(resp);
    }

    #[callee(vis = bypass)]
    pub fn dcache_va_probe_resp(&mut self, resp: VAProbeResp) {
        self.l1_resp_in.push(resp);
    }

    /// Process incoming translate requests, DTLB responses, and L1 probe
    /// responses in the same cycle.
    #[once]
    pub fn up_process(&mut self) {
        // Retire entries whose result was queued last cycle before serving new
        // requests (matches PyMTL3 up_clear -> up_process ordering).
        let mut entries = self.in_flight;
        let mut t = 0;
        while t < MAX_TAGS {
            if entries[t].result_sent {
                entries[t].active = false;
                entries[t].result_sent = false;
            }
            t += 1;
        }

        // Apply same-cycle epoch bumps first so both request emit and response
        // staleness checks observe them.
        let mut epochs = self.trans_epoch;
        let mut epoch_dirty = false;
        for tid in self.epoch_bump_in.drain() {
            if tid < NUM_THREADS {
                epochs[tid] += 1;
                epoch_dirty = true;
            }
        }
        if epoch_dirty {
            self.trans_epoch_next.set(epochs);
        }

        // 1. Merge carried-over + new translate_reqs, serve up to PORTS while
        // respecting the DCACHE_RD_PORTS outstanding-probe cap.
        let mut reqs = self.req_q;
        let mut req_len = self.req_q_len;
        for r in self.req_in.drain() {
            assert!(req_len < Q_CAP, "DTLBProbe: req queue overflow");
            reqs[req_len] = r;
            req_len += 1;
        }

        let mut outstanding_probes = 0usize;
        let mut idx = 0;
        while idx < MAX_TAGS {
            let e = entries[idx];
            if e.active && e.l1_probed && !e.result_sent {
                outstanding_probes += 1;
            }
            idx += 1;
        }

        let nreq = if PORTS < req_len { PORTS } else { req_len };
        let mut served = 0usize;
        while served < nreq {
            if outstanding_probes >= DCACHE_RD_PORTS {
                break;
            }
            outstanding_probes += 1;
            let nr = reqs[served];
            let tag = nr.tag;
            entries[tag].active = true;
            entries[tag].vaddr = nr.vaddr;
            entries[tag].tid = nr.tid;
            entries[tag].is_load = nr.is_load;
            entries[tag].l1_probed = false;
            entries[tag].l1_hit = false;
            entries[tag].l1_data = 0;
            entries[tag].paddr = 0;
            entries[tag].fault = 0;
            entries[tag].dtlb_done = false;
            entries[tag].result_sent = false;
            entries[tag].l1_cancelled = false;
            entries[tag].ident = nr.ident;

            let mut ctx = match self.vm_context_read.try_call(nr.tid) {
                Some(c) => c,
                None => VM_CONTEXT_M_BARE,
            };
            if nr.force_virt {
                ctx.force_virt = true;
            }

            let token = ((ctx.tcsr_gen.wrapping_add(1)) << 44)
                | (((nr.vaddr >> 12) & 0xFFFF_FFFF) << 12)
                | (((nr.ident as u64).wrapping_add(1)) & 0xFFF);
            let era = match nr.era {
                Some(e) => e,
                None => epochs[nr.tid],
            };
            entries[tag].req_era = era;

            let _ = self.dtlb_req.try_call(DtlbReq {
                tag,
                vaddr: nr.vaddr,
                tid: nr.tid,
                is_load: nr.is_load,
                ctx,
                token,
                era,
            });
            let _ = self.dcache_va_probe_req.try_call(VAProbeReq {
                tag,
                vaddr: nr.vaddr,
                memory_type: 0,
            });
            entries[tag].l1_probed = true;
            served += 1;
        }

        let rem_req = req_len - served;
        let mut next_reqs = [TRANSLATE_REQ_EMPTY; Q_CAP];
        let mut k = 0;
        while k < rem_req {
            next_reqs[k] = reqs[served + k];
            k += 1;
        }
        self.req_q_next.set(next_reqs);
        self.req_q_len_next.set(rem_req);

        // 2. Process DTLB responses (up to PORTS per cycle).
        let mut dresps = self.dtlb_resp_q;
        let mut dresp_len = self.dtlb_resp_q_len;
        for r in self.dtlb_resp_in.drain() {
            assert!(dresp_len < Q_CAP, "DTLBProbe: dtlb_resp queue overflow");
            dresps[dresp_len] = r;
            dresp_len += 1;
        }

        let ndresp = if PORTS < dresp_len { PORTS } else { dresp_len };
        let mut k = 0;
        while k < ndresp {
            let resp = dresps[k];
            let tag = resp.tag;
            if entries[tag].active {
                let mut accept = true;
                if resp.epoch != 0 && resp.epoch < entries[tag].req_era {
                    accept = false;
                }
                if accept && resp.hint != 0 {
                    let ident_echo = ((resp.hint & 0xFFF) - 1) as usize;
                    let page_echo = (resp.hint >> 12) & 0xFFFF_FFFF;
                    if entries[tag].ident != ident_echo
                        || ((entries[tag].vaddr >> 12) & 0xFFFF_FFFF) != page_echo
                    {
                        accept = false;
                    }
                }
                if accept {
                    let epoch = resp.epoch;
                    let stale_epoch = epoch != 0 && epoch != epochs[entries[tag].tid];
                    let mut capture_stale = false;
                    if resp.hint != 0 {
                        let cur_cgen = match self.vm_context_read.try_call(entries[tag].tid) {
                            Some(c) => c.tcsr_gen,
                            None => 0,
                        };
                        capture_stale = ((resp.hint >> 44) - 1) != cur_cgen;
                    }
                    entries[tag].resp_epoch = epoch;
                    entries[tag].resp_hint = resp.hint;
                    entries[tag].resp_stale_epoch = stale_epoch;
                    entries[tag].resp_capture_stale = capture_stale;
                    entries[tag].paddr = resp.paddr;
                    entries[tag].fault = resp.fault.fault_code;

                    if !resp.miss {
                        entries[tag].dtlb_done = true;
                        if resp.fault.fault_code != 0 {
                            entries[tag].l1_cancelled = true;
                            if entries[tag].l1_probed {
                                let _ = self
                                    .dcache_va_probe_cancel
                                    .try_call(VAProbeCancel { tag });
                            }
                            self.result_push.push(DtlbProbeResult {
                                tag,
                                paddr: 0,
                                fault: resp.fault,
                                l1_hit: false,
                                l1_data: 0,
                                epoch,
                                hint: resp.hint,
                                stale_epoch,
                                capture_stale,
                            });
                            entries[tag].result_sent = true;
                        } else if entries[tag].l1_cancelled {
                            if entries[tag].l1_probed {
                                let _ = self
                                    .dcache_va_probe_cancel
                                    .try_call(VAProbeCancel { tag });
                            }
                            self.result_push.push(DtlbProbeResult {
                                tag,
                                paddr: resp.paddr,
                                fault: FAULT_NONE,
                                l1_hit: false,
                                l1_data: 0,
                                epoch,
                                hint: resp.hint,
                                stale_epoch,
                                capture_stale,
                            });
                            entries[tag].result_sent = true;
                        } else {
                            let _ = self.dcache_va_probe_pa.try_call(VAProbePA {
                                tag,
                                paddr: resp.paddr,
                                memory_type: 0,
                            });
                        }
                    } else {
                        entries[tag].l1_cancelled = true;
                    }
                }
            }
            k += 1;
        }

        let rem_dresp = dresp_len - ndresp;
        let mut next_dresps = [DTLB_RESP_EMPTY; Q_CAP];
        let mut k = 0;
        while k < rem_dresp {
            next_dresps[k] = dresps[ndresp + k];
            k += 1;
        }
        self.dtlb_resp_q_next.set(next_dresps);
        self.dtlb_resp_q_len_next.set(rem_dresp);

        // 3. Process L1 probe responses (up to PORTS per cycle).
        let mut lresps = self.l1_resp_q;
        let mut lresp_len = self.l1_resp_q_len;
        for r in self.l1_resp_in.drain() {
            assert!(lresp_len < Q_CAP, "DTLBProbe: l1_resp queue overflow");
            lresps[lresp_len] = r;
            lresp_len += 1;
        }

        let nlresp = if PORTS < lresp_len { PORTS } else { lresp_len };
        let mut k = 0;
        while k < nlresp {
            let resp = lresps[k];
            let tag = resp.tag;
            if entries[tag].active && !entries[tag].l1_cancelled {
                entries[tag].l1_hit = resp.hit;
                entries[tag].l1_data = resp.data;
                if entries[tag].dtlb_done && !entries[tag].result_sent {
                    let fault_code = entries[tag].fault;
                    self.result_push.push(DtlbProbeResult {
                        tag,
                        paddr: entries[tag].paddr,
                        fault: FaultInfo {
                            fault_valid: fault_code != 0,
                            fault_code,
                            fault_addr: 0,
                            fault_addr2: 0,
                            fault_inst: 0,
                        },
                        l1_hit: resp.hit,
                        l1_data: resp.data,
                        epoch: entries[tag].resp_epoch,
                        hint: entries[tag].resp_hint,
                        stale_epoch: entries[tag].resp_stale_epoch,
                        capture_stale: entries[tag].resp_capture_stale,
                    });
                    entries[tag].result_sent = true;
                }
            }
            k += 1;
        }

        let rem_lresp = lresp_len - nlresp;
        let mut next_lresps = [VA_PROBE_RESP_EMPTY; Q_CAP];
        let mut k = 0;
        while k < rem_lresp {
            next_lresps[k] = lresps[nlresp + k];
            k += 1;
        }
        self.l1_resp_q_next.set(next_lresps);
        self.l1_resp_q_len_next.set(rem_lresp);

        self.in_flight_next.set(entries);
    }

    /// Fire up to `PORTS` registered `translate_result`s per cycle from
    /// committed `result_q`, decoupled from `up_process`.
    #[once]
    pub fn up_fire_result(&mut self) {
        let n = if PORTS < self.result_q_len {
            PORTS
        } else {
            self.result_q_len
        };
        let mut fired = 0usize;
        while fired < n {
            if self.translate_result.try_call(self.result_q[fired]).is_some() {
                fired += 1;
            } else {
                break;
            }
        }
        self.fire_count_next.set(fired);
    }

    #[commit]
    pub fn commit(&mut self) {
        // Pop results fired last cycle, then append newly pushed results.
        let fired = if self.fire_count_next.valid() {
            self.fire_count_next.peek()
        } else {
            0
        };
        let remaining = self.result_q_len - fired;
        let mut i = 0;
        while i < remaining {
            self.result_q[i] = self.result_q[fired + i];
            i += 1;
        }
        let mut new_len = remaining;
        for r in self.result_push.drain() {
            assert!(new_len < Q_CAP, "DTLBProbe: result queue overflow");
            self.result_q[new_len] = r;
            new_len += 1;
        }
        let mut j = new_len;
        while j < self.result_q_len {
            self.result_q[j] = DTLB_PROBE_RESULT_EMPTY;
            j += 1;
        }
        self.result_q_len = new_len;
    }
}
