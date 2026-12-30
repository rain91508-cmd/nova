//! LSQv2 `DTLBProbeCL` — DTLB translation + VIPT speculative L1 probe + PMA/PBMT
//! classification (`docs/spec/block/DTLBProbeCL_SubBlock_Spec.md`).
//!
//! Key LSQv2 E2 rules:
//! - No epoch stamp anywhere; freshness is structural under the echo hold.
//! - In-flight tables key on `(is_sq, tlb_hint)`, never on routing `tag`.
//! - `DTLBPorts = 7` service width; LQ VA-probe group = 3, SQ VA-probe group = 2.
//! - 4-valued `cmd ∈ {CMD_LD, CMD_ST, CMD_ATOM_W, CMD_CBO_M}` (CA-3).
//! - L1 VA probe fires regardless of `memory_type` (no probe-skip port).
//! - `classify_mem_type(&pma_table, paddr, pbmt)` runs at translation time.
//! - `tlb_walk_done[tid]` means outstanding set for `tid` is empty.

use crate::cl::lsq_v2::config::{DCACHE_READ_PORTS, DTLB_PORTS, STORE_ADDR_PORTS};
use crate::cl::lsq_v2::types::{self, PmaTable, CMD_LD, PBMT_PMA};
use crate::cl::types::{FaultInfo, FAULT_NONE, MEM_TYPE_CACHEABLE};
use ratchet::{cl_component, cl_impl, Caller, ClTrace, Next, PendingBatch};

pub const DTLB_PROBE_TABLE_CAP: usize = 32;

/// LSQv2 `translate_req` input (DTLBProbeCL §1.1): no era field.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct DtlbTranslateReq {
    pub tag: usize,
    pub vaddr: u64,
    pub tid: usize,
    pub cmd: u8,
    pub tlb_hint: u32,
    pub force_virt: bool,
    pub is_sq: bool,
}

pub const DTLB_TRANSLATE_REQ_EMPTY: DtlbTranslateReq = DtlbTranslateReq {
    tag: 0,
    vaddr: 0,
    tid: 0,
    cmd: CMD_LD,
    tlb_hint: 0,
    force_virt: false,
    is_sq: false,
};

/// Inbound DTLB response from in-core MMU / TB responder (DTLBProbeCL §1.3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct DtlbMmuResp {
    pub tag: usize,
    pub is_sq: bool,
    pub tlb_hint: u32,
    pub paddr: u64,
    pub fault: FaultInfo,
    pub miss: bool,
    /// Svpbmt PTE.PBMT (`00`=PMA, `01`=NC, `10`=IO; `11` faults before classify).
    pub pbmt: u8,
}

pub const DTLB_MMU_RESP_EMPTY: DtlbMmuResp = DtlbMmuResp {
    tag: 0,
    is_sq: false,
    tlb_hint: 0,
    paddr: 0,
    fault: FAULT_NONE,
    miss: false,
    pbmt: PBMT_PMA,
};

/// Speculative VA probe request to L1D (DTLBProbeCL §1.4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct DtlbVaProbeReq {
    pub tag: usize,
    pub vaddr: u64,
    pub is_sq: bool,
    pub tlb_hint: u32,
}

/// PA leg of the L1D probe (Block §3.4 E3: `memory_type` rides PA leg only).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct DtlbVaProbePa {
    pub tag: usize,
    pub paddr: u64,
    pub memory_type: u8,
    pub is_sq: bool,
    pub tlb_hint: u32,
}

/// L1D VA probe response (DTLBProbeCL §1.5).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct DtlbVaProbeResp {
    pub tag: usize,
    pub is_sq: bool,
    pub tlb_hint: u32,
    pub hit: bool,
    pub data: u64,
}

/// 7-field `translate_result` output (Block §3.1, §3.3, DTLBProbeCL §1.6) plus `miss` arm.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct DtlbTranslateResult {
    pub tag: usize,
    pub paddr: u64,
    pub fault: FaultInfo,
    pub l1_hit: bool,
    pub l1_data: u64,
    pub memory_type: u8,
    pub tlb_hint: u32,
    pub is_sq: bool,
    pub miss: bool,
}

pub const DTLB_TRANSLATE_RESULT_EMPTY: DtlbTranslateResult = DtlbTranslateResult {
    tag: 0,
    paddr: 0,
    fault: FAULT_NONE,
    l1_hit: false,
    l1_data: 0,
    memory_type: MEM_TYPE_CACHEABLE,
    tlb_hint: 0,
    is_sq: false,
    miss: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct InFlightEntry {
    valid: bool,
    is_sq: bool,
    tlb_hint: u32,
    tag: usize,
    tid: usize,
    vaddr: u64,
    probe_sent: bool,
    probe_done: bool,
    l1_hit: bool,
    l1_data: u64,
    dtlb_done: bool,
    paddr: u64,
    fault: FaultInfo,
    memory_type: u8,
}

const IN_FLIGHT_EMPTY: InFlightEntry = InFlightEntry {
    valid: false,
    is_sq: false,
    tlb_hint: 0,
    tag: 0,
    tid: 0,
    vaddr: 0,
    probe_sent: false,
    probe_done: false,
    l1_hit: false,
    l1_data: 0,
    dtlb_done: false,
    paddr: 0,
    fault: FAULT_NONE,
    memory_type: MEM_TYPE_CACHEABLE,
};

#[cl_component]
pub struct DtlbProbeV2CL<const NT: usize = 1> {
    #[state(default = [IN_FLIGHT_EMPTY; DTLB_PROBE_TABLE_CAP])]
    in_flight: [InFlightEntry; DTLB_PROBE_TABLE_CAP],

    // Staged outbound queues (drained in #[once]).
    #[state(default = [DTLB_TRANSLATE_REQ_EMPTY; DTLB_PORTS])]
    staged_mmu_req: [DtlbTranslateReq; DTLB_PORTS],
    #[state(default = 0)]
    staged_mmu_len: usize,
    #[next]
    staged_mmu_len_next: Next<usize>,

    #[state(default = [DtlbVaProbeReq { tag: 0, vaddr: 0, is_sq: false, tlb_hint: 0 }; DTLB_PORTS])]
    staged_va_probe: [DtlbVaProbeReq; DTLB_PORTS],
    #[state(default = 0)]
    staged_va_len: usize,
    #[next]
    staged_va_len_next: Next<usize>,

    #[state(default = [DtlbVaProbePa { tag: 0, paddr: 0, memory_type: MEM_TYPE_CACHEABLE, is_sq: false, tlb_hint: 0 }; DTLB_PORTS])]
    staged_pa_probe: [DtlbVaProbePa; DTLB_PORTS],
    #[state(default = 0)]
    staged_pa_len: usize,
    #[next]
    staged_pa_len_next: Next<usize>,

    #[state(default = [DTLB_TRANSLATE_RESULT_EMPTY; DTLB_PORTS])]
    staged_result: [DtlbTranslateResult; DTLB_PORTS],
    #[state(default = 0)]
    staged_result_len: usize,
    #[next]
    staged_result_len_next: Next<usize>,

    // Layer-1 buffered inputs.
    #[pending]
    pending_req: PendingBatch<DtlbTranslateReq, DTLB_PORTS>,
    #[pending]
    pending_mmu_resp: PendingBatch<DtlbMmuResp, DTLB_PORTS>,
    #[pending]
    pending_probe_resp: PendingBatch<DtlbVaProbeResp, DTLB_PORTS>,

    #[caller]
    pub out_mmu_req: Caller<DtlbTranslateReq, ()>,
    #[caller]
    pub out_va_probe_req: Caller<DtlbVaProbeReq, ()>,
    #[caller]
    pub out_va_probe_pa: Caller<DtlbVaProbePa, ()>,
    #[caller]
    pub out_translate_result: Caller<DtlbTranslateResult, ()>,

    pub pma_table: PmaTable,
}

impl<const NT: usize> DtlbProbeV2CL<NT> {
    pub fn construct(pma_table: PmaTable) -> Self {
        Self::cl_new(pma_table)
    }

    pub fn construct_default() -> Self {
        Self::cl_new(PmaTable::default_all_cacheable())
    }
}

#[cl_impl]
impl<const NT: usize> DtlbProbeV2CL<NT> {
    #[callee]
    pub fn translate_req(&mut self, req: DtlbTranslateReq) {
        assert!(req.tid < NT, "DtlbProbeV2::translate_req tid out of range");
        self.pending_req.push(req);
    }

    #[callee]
    pub fn dtlb_resp(&mut self, resp: DtlbMmuResp) {
        self.pending_mmu_resp.push(resp);
    }

    #[callee]
    pub fn dcache_va_probe_resp(&mut self, resp: DtlbVaProbeResp) {
        self.pending_probe_resp.push(resp);
    }

    /// Walk-drain signal (DTLBProbeCL §3.5): true iff no in-flight entries exist for `tid`.
    #[callee]
    pub fn tlb_walk_done(&self, tid: usize) -> bool {
        assert!(tid < NT, "DtlbProbeV2::tlb_walk_done tid out of range");
        let mut i = 0;
        while i < DTLB_PROBE_TABLE_CAP {
            if self.in_flight[i].valid && self.in_flight[i].tid == tid {
                return false;
            }
            i += 1;
        }
        true
    }

    #[once]
    pub fn up_emit(&mut self) {
        let mut m = 0;
        while m < self.staged_mmu_len {
            let _ = self.out_mmu_req.try_call(self.staged_mmu_req[m]);
            m += 1;
        }
        if self.staged_mmu_len > 0 {
            self.staged_mmu_len_next.set(0);
        }

        let mut v = 0;
        while v < self.staged_va_len {
            let _ = self.out_va_probe_req.try_call(self.staged_va_probe[v]);
            v += 1;
        }
        if self.staged_va_len > 0 {
            self.staged_va_len_next.set(0);
        }

        let mut p = 0;
        while p < self.staged_pa_len {
            let _ = self.out_va_probe_pa.try_call(self.staged_pa_probe[p]);
            p += 1;
        }
        if self.staged_pa_len > 0 {
            self.staged_pa_len_next.set(0);
        }

        let mut r = 0;
        while r < self.staged_result_len {
            let _ = self.out_translate_result.try_call(self.staged_result[r]);
            r += 1;
        }
        if self.staged_result_len > 0 {
            self.staged_result_len_next.set(0);
        }
    }

    #[commit]
    pub fn commit_state(&mut self) {
        let mut mmu_len = 0usize;
        let mut va_len = 0usize;
        let mut pa_len = 0usize;
        let mut res_len = 0usize;
        let mut lq_probe_cnt = 0usize;
        let mut sq_probe_cnt = 0usize;

        // 1. Accept incoming translate_req: allocate (is_sq, tlb_hint) entry, issue MMU req & VA probe.
        for req in self.pending_req.drain() {
            let mut slot = DTLB_PROBE_TABLE_CAP;
            let mut i = 0;
            while i < DTLB_PROBE_TABLE_CAP {
                if self.in_flight[i].valid
                    && self.in_flight[i].is_sq == req.is_sq
                    && self.in_flight[i].tlb_hint == req.tlb_hint
                {
                    slot = i;
                    break;
                } else if !self.in_flight[i].valid && slot == DTLB_PROBE_TABLE_CAP {
                    slot = i;
                }
                i += 1;
            }
            assert!(slot < DTLB_PROBE_TABLE_CAP, "DtlbProbeV2: in_flight table overflow");

            // Load-side probes take priority; excess store probes drop with l1_hit = false (§1.1).
            let send_probe = if !req.is_sq {
                if lq_probe_cnt < DCACHE_READ_PORTS {
                    lq_probe_cnt += 1;
                    true
                } else {
                    false
                }
            } else if sq_probe_cnt < STORE_ADDR_PORTS {
                sq_probe_cnt += 1;
                true
            } else {
                false
            };

            self.in_flight[slot] = InFlightEntry {
                valid: true,
                is_sq: req.is_sq,
                tlb_hint: req.tlb_hint,
                tag: req.tag,
                tid: req.tid,
                vaddr: req.vaddr,
                probe_sent: send_probe,
                probe_done: !send_probe, // dropped store probe resolves immediately as l1_hit=false
                l1_hit: false,
                l1_data: 0,
                dtlb_done: false,
                paddr: 0,
                fault: FAULT_NONE,
                memory_type: MEM_TYPE_CACHEABLE,
            };

            if mmu_len < DTLB_PORTS {
                self.staged_mmu_req[mmu_len] = req;
                mmu_len += 1;
            }
            if send_probe && va_len < DTLB_PORTS {
                self.staged_va_probe[va_len] = DtlbVaProbeReq {
                    tag: req.tag,
                    vaddr: req.vaddr,
                    is_sq: req.is_sq,
                    tlb_hint: req.tlb_hint,
                };
                va_len += 1;
            }
        }

        // 2. Consume L1D VA probe responses keyed by (is_sq, tlb_hint).
        for pr in self.pending_probe_resp.drain() {
            let mut i = 0;
            while i < DTLB_PROBE_TABLE_CAP {
                let e = self.in_flight[i];
                if e.valid && e.is_sq == pr.is_sq && e.tlb_hint == pr.tlb_hint {
                    self.in_flight[i].probe_done = true;
                    self.in_flight[i].l1_hit = pr.hit;
                    self.in_flight[i].l1_data = pr.data;
                    break;
                }
                i += 1;
            }
        }

        // 3. Consume MMU DTLB responses: classify memory_type (Block §5.2), emit VA probe PA leg,
        //    and emit translate_result (or miss arm).
        for mr in self.pending_mmu_resp.drain() {
            let mut found = DTLB_PROBE_TABLE_CAP;
            let mut i = 0;
            while i < DTLB_PROBE_TABLE_CAP {
                let e = self.in_flight[i];
                if e.valid && e.is_sq == mr.is_sq && e.tlb_hint == mr.tlb_hint {
                    found = i;
                    break;
                }
                i += 1;
            }
            if found == DTLB_PROBE_TABLE_CAP {
                continue;
            }

            if mr.miss {
                // Miss arm: emit miss notification; entry stays in_flight until walk completes!
                if res_len < DTLB_PORTS {
                    self.staged_result[res_len] = DtlbTranslateResult {
                        tag: mr.tag,
                        paddr: 0,
                        fault: FAULT_NONE,
                        l1_hit: false,
                        l1_data: 0,
                        memory_type: MEM_TYPE_CACHEABLE,
                        tlb_hint: mr.tlb_hint,
                        is_sq: mr.is_sq,
                        miss: true,
                    };
                    res_len += 1;
                }
                continue;
            }

            let mem_type = if mr.fault.fault_valid {
                MEM_TYPE_CACHEABLE
            } else {
                types::pure::classify_mem_type(&self.pma_table, mr.paddr, mr.pbmt)
            };

            self.in_flight[found].dtlb_done = true;
            self.in_flight[found].paddr = mr.paddr;
            self.in_flight[found].fault = mr.fault;
            self.in_flight[found].memory_type = mem_type;

            if self.in_flight[found].probe_sent && !mr.fault.fault_valid && pa_len < DTLB_PORTS {
                self.staged_pa_probe[pa_len] = DtlbVaProbePa {
                    tag: self.in_flight[found].tag,
                    paddr: mr.paddr,
                    memory_type: mem_type,
                    is_sq: mr.is_sq,
                    tlb_hint: mr.tlb_hint,
                };
                pa_len += 1;
            }
        }

        // 4. Emit completed translate_results (dtlb_done && (probe_done || fault)).
        let mut i = 0;
        while i < DTLB_PROBE_TABLE_CAP && res_len < DTLB_PORTS {
            let e = self.in_flight[i];
            if e.valid && e.dtlb_done && (e.probe_done || e.fault.fault_valid) {
                self.staged_result[res_len] = DtlbTranslateResult {
                    tag: e.tag,
                    paddr: e.paddr,
                    fault: e.fault,
                    l1_hit: if e.fault.fault_valid { false } else { e.l1_hit },
                    l1_data: e.l1_data,
                    memory_type: e.memory_type,
                    tlb_hint: e.tlb_hint,
                    is_sq: e.is_sq,
                    miss: false,
                };
                res_len += 1;
                self.in_flight[i] = IN_FLIGHT_EMPTY;
            }
            i += 1;
        }

        self.staged_mmu_len = mmu_len;
        self.staged_va_len = va_len;
        self.staged_pa_len = pa_len;
        self.staged_result_len = res_len;
    }
}
