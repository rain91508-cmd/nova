//! FetchCL + PerThreadFetchCL: Decoupled front-end Fetch stage (ADR-0052 D13/D14/D16/D17,
//! #129 persistent I-cache request hold, Q12 fence.i flush), converted from
//! `fetch_cl.py` and `per_thread_fetch_cl.py`.
//!
//! Architecture & invariants:
//! - Per-thread two-stage fetch-window assembler (`AB0`/`AB1`, each holding one
//!   `FT_SIZE` = 32B window + `FetchTargetStamp`) driven by a 2-byte granule pointer
//!   `ptr` (`-1` = un-seated). Handles 16-bit RVC, 32-bit base, and `AB0`->`AB1`
//!   cross-window straddling instructions without a merge register.
//! - Prefetch Data Buffer (PDB) ledger per thread (`PDB_FREE` / `PDB_ALLOCATED` /
//!   `PDB_DATA_VALID` / `PDB_DISCARDED`) tracking outstanding I-cache window requests;
//!   `ftq_pop_head` is raised on stage fill (ADR-0052 D13 ruling 3).
//! - ADR-0052 D17 assembly seal: synchronous fetch faults (I-cache fault or
//!   `misa.C == 0` misaligned fetch) emit one faulting `DynInstFetchDecode` and seal
//!   the thread until squash or reset.
//! - Persistent `#129` I-cache request hold + Q12 `fence.i` `icache_flush` raise.
//! - Squash priority: Priority 2 Commit squash > Priority 4 Decode squash.
//! - Spec Change 7 pull-model drain (`decode_drain_sel` + `get_fd_tid_not_empty`)
//!   assigning monotonically increasing global `seqnum` (starting at 1).

use crate::cl::params::{FETCH_PDB_ENTRIES, FT_SIZE, MAX_THREADS, MAX_WIDTH};
use crate::cl::types::{
    DecodeDrainSelReq, DecodeSquashToFetchReq, DynInstFetchDecode, FTQHeadEntry, FetchBackwardCtrl,
    FetchTargetStamp, FetchToDecodeReq, FetchToICacheReq, ICacheFlushReq, ICacheToFetchResp,
    PopHeadReq, VMContext, DYN_INST_FD_EMPTY, FAULT_MISALIGNED_FETCH,
    FETCH_TARGET_STAMP_EMPTY, FETCH_TO_ICACHE_REQ_EMPTY, FLUSH_INVALIDATE_ALL,
    ICACHE_FLUSH_REQ_EMPTY, VM_CONTEXT_M_BARE,
};
use ratchet::{cl_component, cl_impl, Bits, Caller, ClTrace, Pending, PendingBatch};

pub const FETCH_STATUS_RUNNING: u8 = 0;
pub const FETCH_STATUS_IDLE: u8 = 1;
pub const FETCH_STATUS_SQUASHING: u8 = 2;
pub const FETCH_STATUS_TRAP_PENDING: u8 = 5;

pub const PDB_FREE: u8 = 0;
pub const PDB_ALLOCATED: u8 = 1;
pub const PDB_DATA_VALID: u8 = 2;
pub const PDB_DISCARDED: u8 = 3;

const WINDOW_GRANULES: usize = FT_SIZE / 2; // 16 granules of 2 bytes

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PdbEntry {
    pub state: u8,
    pub vaddr: u64,
    pub txn_id: u16,
    pub data: Bits<512>,
    pub fault: u16,
    pub fault_addr: u64,
    pub fault_addr2: u64,
    pub fault_inst: u64,
    pub stamp: FetchTargetStamp,
}

pub const PDB_ENTRY_EMPTY: PdbEntry = PdbEntry {
    state: PDB_FREE,
    vaddr: 0,
    txn_id: 0,
    data: Bits::<512>::ZERO,
    fault: 0,
    fault_addr: 0,
    fault_addr2: 0,
    fault_inst: 0,
    stamp: FETCH_TARGET_STAMP_EMPTY,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct AssembleStage {
    pub valid: bool,
    pub pc: u64,
    pub data: Bits<512>,
    pub fault: u16,
    pub fault_addr: u64,
    pub fault_addr2: u64,
    pub fault_inst: u64,
    pub stamp: FetchTargetStamp,
}

pub const ASSEMBLE_STAGE_EMPTY: AssembleStage = AssembleStage {
    valid: false,
    pc: 0,
    data: Bits::<512>::ZERO,
    fault: 0,
    fault_addr: 0,
    fault_addr2: 0,
    fault_inst: 0,
    stamp: FETCH_TARGET_STAMP_EMPTY,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct FetchStepDelta<const NT: usize, const FQ_CAP: usize, const PDB_CAP: usize> {
    seq_num_counter: u64,
    rr_ptr: usize,
    wrote_to_tb: bool,
    status: [u8; NT],
    ptr: [i32; NT],
    assembly_sealed: [bool; NT],
    peek_rearm: [bool; NT],
    interrupt_pending: [bool; NT],
    trap_pending: [bool; NT],
    stages: [[AssembleStage; 2]; NT],
    pdb: [[PdbEntry; PDB_CAP]; NT],
    pdb_head: [usize; NT],
    pdb_count: [usize; NT],
    fq_data: [[DynInstFetchDecode; FQ_CAP]; NT],
    fq_head: [usize; NT],
    fq_count: [usize; NT],
    held_icache_req_valid: bool,
    held_icache_req: FetchToICacheReq,
    held_flush_valid: bool,
    held_flush: ICacheFlushReq,
    perf_pdb_allocs: u64,
    perf_ab_fills: u64,
    perf_straddle_emitted: u64,
}

#[ratchet::cl_pure]
pub mod pure {
    use super::WINDOW_GRANULES;
    use crate::cl::params::FT_SIZE;
    use crate::cl::types::{
        DynInstFetchDecode, FTQHeadEntry, FetchTargetStamp, FetchToICacheReq, TermKind, VMContext,
        DYN_INST_FD_EMPTY, FETCH_TARGET_STAMP_EMPTY, FETCH_TO_ICACHE_REQ_EMPTY,
    };
    use ratchet::Bits;

    pub fn window_base_of(vaddr: u64) -> u64 {
        let mask = (FT_SIZE as u64).wrapping_sub(1);
        vaddr & !mask
    }

    pub fn stamp_from_ftq(e: &FTQHeadEntry) -> FetchTargetStamp {
        let mut s = FETCH_TARGET_STAMP_EMPTY;
        s.valid = true;
        s.start_pc = e.start_pc;
        s.end_pc = e.end_pc;
        s.bb_idx = match e.ft_bb_idx {
            Some(v) => Some(v as u8),
            None => None,
        };
        s.window_base = e.window_base;
        s.slots_valid = e.slots_valid;
        s.pred_target = e.pred_target;
        s.is_branch = e.is_branch;
        s.term_kind = e.term_kind;
        s.term_slot = e.term_slot;
        s
    }

    pub fn read_hw(data: Bits<512>, granule: usize) -> u16 {
        let bit_shift = granule.wrapping_mul(16);
        let shifted = data >> bit_shift;
        (shifted.to_u64() & 0xFFFF) as u16
    }

    pub fn build_icache_req(
        vaddr: u64,
        tid: usize,
        txn_id: u16,
        vctx: &VMContext,
    ) -> FetchToICacheReq {
        let mut r = FETCH_TO_ICACHE_REQ_EMPTY;
        r.valid = true;
        r.vaddr = vaddr;
        r.size = FT_SIZE;
        r.tid = tid;
        r.txn_id = txn_id;
        r.cur_priv = vctx.cur_priv;
        r.satp = vctx.satp;
        r.mxr = vctx.mxr;
        r.sum = vctx.sum;
        r.v = vctx.v;
        r.force_virt = vctx.force_virt;
        r.vsatp = vctx.vsatp;
        r.hgatp = vctx.hgatp;
        r.hade_m = vctx.hade_m;
        r.hade_h = vctx.hade_h;
        r
    }

    pub fn build_inst(
        tid: usize,
        pc: u64,
        mach: u32,
        inst_size: u8,
        stamp: &FetchTargetStamp,
        is_terminal: bool,
    ) -> DynInstFetchDecode {
        let mut d = DYN_INST_FD_EMPTY;
        d.tid = tid;
        d.pc = pc;
        d.inst_size = inst_size;
        d.static_opcode = mach;
        d.bb_idx = stamp.bb_idx;
        d.ftq_is_branch = stamp.is_branch;
        // ADR-0051: BTB/FTQ slots_valid and term_slot are keyed by the last 2 bytes of the instruction.
        let last2_pc = pc.wrapping_add(if inst_size == 4 { 2 } else { 0 });
        let slot = if last2_pc >= stamp.window_base {
            (last2_pc.wrapping_sub(stamp.window_base).wrapping_shr(1) & 0x1F) as u8
        } else {
            0
        };
        d.slot = slot;
        d.is_member = if slot < 16 {
            ((stamp.slots_valid.wrapping_shr(slot as u32)) & 1) != 0
        } else {
            false
        };
        let taken = is_terminal && stamp.term_kind != TermKind::NoTerminal && stamp.pred_target != 0;
        d.pred_taken = taken;
        d.pred_pc = if taken {
            stamp.pred_target
        } else {
            pc.wrapping_add(inst_size as u64)
        };
        d
    }

    pub fn build_fault_inst(
        tid: usize,
        pc: u64,
        fault: u64,
        fault_addr: u64,
        fault_addr2: u64,
        fault_inst: u64,
        stamp: &FetchTargetStamp,
    ) -> DynInstFetchDecode {
        let mut d = DYN_INST_FD_EMPTY;
        d.tid = tid;
        d.pc = pc;
        d.pred_pc = pc.wrapping_add(4);
        d.inst_size = 4;
        d.bb_idx = stamp.bb_idx;
        d.fault = fault;
        d.fault_addr = if fault_addr != 0 { fault_addr } else { pc };
        d.fault_addr2 = fault_addr2;
        d.fault_inst = fault_inst;
        d
    }

    pub fn start_granule(stamp: &FetchTargetStamp, stage_pc: u64) -> i32 {
        if stamp.start_pc >= stage_pc {
            let g = stamp.start_pc.wrapping_sub(stage_pc).wrapping_shr(1) as usize;
            if g < WINDOW_GRANULES {
                g as i32
            } else {
                0
            }
        } else {
            0
        }
    }
}

#[cl_component]
pub struct FetchCL<
    const NT: usize = MAX_THREADS,
    const W: usize = MAX_WIDTH,
    const FQ_CAP: usize = 32,
    const PDB_CAP: usize = FETCH_PDB_ENTRIES,
> {
    // Global state.
    #[state(default = 1)]
    pub state_seq_num_counter: u64,
    #[state(default = 0)]
    pub state_rr_ptr: usize,
    #[state(default = false)]
    pub state_wrote_to_tb: bool,

    // Per-thread fetch FSM, ADR-0052 D16 pointer, D17 assembly seal, AB0/AB1 stages, PDB, FQ.
    #[state(default = [FETCH_STATUS_IDLE; NT])]
    pub state_status: [u8; NT],
    #[state(default = [-1; NT])]
    pub state_ptr: [i32; NT],
    #[state(default = [false; NT])]
    pub state_assembly_sealed: [bool; NT],
    #[state(default = [false; NT])]
    pub state_peek_rearm: [bool; NT],
    #[state(default = [false; NT])]
    pub state_interrupt_pending: [bool; NT],
    #[state(default = [false; NT])]
    pub state_trap_pending: [bool; NT],

    #[state(default = [[ASSEMBLE_STAGE_EMPTY; 2]; NT])]
    pub state_stages: [[AssembleStage; 2]; NT],
    #[state(default = [[PDB_ENTRY_EMPTY; PDB_CAP]; NT])]
    pub state_pdb: [[PdbEntry; PDB_CAP]; NT],
    #[state(default = [0; NT])]
    pub state_pdb_head: [usize; NT],
    #[state(default = [0; NT])]
    pub state_pdb_count: [usize; NT],

    #[state(default = [[DYN_INST_FD_EMPTY; FQ_CAP]; NT])]
    state_fq_data: [[DynInstFetchDecode; FQ_CAP]; NT],
    #[state(default = [0; NT])]
    state_fq_head: [usize; NT],
    #[state(default = [0; NT])]
    pub state_fq_count: [usize; NT],

    // Persistent #129 I-cache request hold & Q12 fence.i flush hold.
    #[state(default = false)]
    pub state_held_icache_req_valid: bool,
    #[state(default = FETCH_TO_ICACHE_REQ_EMPTY)]
    pub state_held_icache_req: FetchToICacheReq,
    #[state(default = false)]
    pub state_held_flush_valid: bool,
    #[state(default = ICACHE_FLUSH_REQ_EMPTY)]
    pub state_held_flush: ICacheFlushReq,

    // ADR-0052 D15 / D9.4 perf counters.
    #[state(default = 0)]
    pub state_perf_pdb_allocs: u64,
    #[state(default = 0)]
    pub state_perf_ab_fills: u64,
    #[state(default = 0)]
    pub state_perf_straddle_emitted: u64,

    // Layer-1 pending inputs.
    #[pending(vis = bypass)]
    pending_icache_resps: PendingBatch<ICacheToFetchResp, 4>,
    #[pending(vis = bypass)]
    pending_bc: Pending<FetchBackwardCtrl<NT>>,
    #[pending(vis = bypass)]
    pending_decode_squash: Pending<DecodeSquashToFetchReq>,
    #[pending(vis = bypass)]
    pending_decode_drain: Pending<DecodeDrainSelReq>,

    // Staged commit delta.
    #[pending]
    next_step: Pending<FetchStepDelta<NT, FQ_CAP, PDB_CAP>>,

    // Caller outputs.
    #[caller]
    pub fetch_to_decode: Caller<FetchToDecodeReq<W, NT>, ()>,
    #[caller]
    pub icache_req: Caller<FetchToICacheReq, ()>,
    #[caller]
    pub icache_flush: Caller<ICacheFlushReq, ()>,
    #[caller]
    pub ftq_pop_head: Caller<PopHeadReq, ()>,
    #[caller]
    pub ftq_peek_peek: Caller<usize, Option<FTQHeadEntry>>,
    #[caller]
    pub ftq_peek_valid: Caller<usize, bool>,
    #[caller]
    pub ftq_peek_advance: Caller<usize, ()>,
    #[caller]
    pub ftq_peek_reset: Caller<usize, ()>,
    #[caller]
    pub csr_read: Caller<(usize, u32), u64>,
    #[caller]
    pub csr_vm_read: Caller<usize, VMContext>,
}

impl<const NT: usize, const W: usize, const FQ_CAP: usize, const PDB_CAP: usize>
    FetchCL<NT, W, FQ_CAP, PDB_CAP>
{
    pub fn construct() -> Self {
        assert!(NT >= 1 && W >= 1 && FQ_CAP >= W && PDB_CAP >= 2);
        Self::cl_new()
    }
}

#[cl_impl]
impl<const NT: usize, const W: usize, const FQ_CAP: usize, const PDB_CAP: usize>
    FetchCL<NT, W, FQ_CAP, PDB_CAP>
{
    #[callee(vis = bypass)]
    pub fn icache_resp(&mut self, resp: ICacheToFetchResp) {
        if resp.valid {
            self.pending_icache_resps.push(resp);
        }
    }

    #[callee(rdy = !self.pending_bc.valid(), vis = bypass)]
    pub fn backward_ctrl(&mut self, req: FetchBackwardCtrl<NT>) {
        self.pending_bc.set(req);
    }

    #[callee(rdy = !self.pending_decode_squash.valid(), vis = bypass)]
    pub fn decode_squash_to_fetch(&mut self, req: DecodeSquashToFetchReq) {
        self.pending_decode_squash.set(req);
    }

    #[callee(rdy = !self.pending_decode_drain.valid(), vis = bypass)]
    pub fn decode_drain_sel(&mut self, req: DecodeDrainSelReq) {
        self.pending_decode_drain.set(req);
    }

    /// Combinational query for Decode's pull-model bootstrap.
    #[callee]
    pub fn get_fd_tid_not_empty(&self, tid: usize) -> bool {
        if tid < NT {
            self.state_fq_count[tid] > 0
        } else {
            false
        }
    }

    #[once]
    pub fn up_dispatch(&mut self) {
        let mut seq_ctr = self.state_seq_num_counter;
        let mut rr_ptr = self.state_rr_ptr;
        let mut wrote_to_tb = false;
        let mut status = self.state_status;
        let mut ptr = self.state_ptr;
        let mut sealed = self.state_assembly_sealed;
        let mut peek_rearm = self.state_peek_rearm;
        let mut int_pend = self.state_interrupt_pending;
        let mut trap_pend = self.state_trap_pending;
        let mut stages = self.state_stages;
        let mut pdb = self.state_pdb;
        let mut pdb_head = self.state_pdb_head;
        let mut pdb_count = self.state_pdb_count;
        let mut fq_data = self.state_fq_data;
        let mut fq_head = self.state_fq_head;
        let mut fq_count = self.state_fq_count;
        let mut held_ic_valid = self.state_held_icache_req_valid;
        let mut held_ic = self.state_held_icache_req;
        let mut held_fl_valid = self.state_held_flush_valid;
        let mut held_fl = self.state_held_flush;
        let mut perf_allocs = self.state_perf_pdb_allocs;
        let mut perf_fills = self.state_perf_ab_fills;
        let mut perf_straddles = self.state_perf_straddle_emitted;

        let mut squashed_tid = [false; NT];

        // ---- Step 1: Commit squash (Priority 2) & Q12 fence.i flush ----
        if let Some(bc) = self.pending_bc.try_consume() {
            let mut t = 0;
            while t < NT {
                let ci = bc.commit_info[t];
                if ci.squash {
                    squashed_tid[t] = true;
                    status[t] = FETCH_STATUS_SQUASHING;
                    ptr[t] = -1;
                    sealed[t] = false;
                    peek_rearm[t] = true;
                    stages[t][0] = ASSEMBLE_STAGE_EMPTY;
                    stages[t][1] = ASSEMBLE_STAGE_EMPTY;
                    fq_head[t] = 0;
                    fq_count[t] = 0;
                    // Mark in-flight PDB entries Discarded, free ready ones.
                    let mut p = 0;
                    while p < PDB_CAP {
                        if pdb[t][p].state == PDB_ALLOCATED {
                            pdb[t][p].state = PDB_DISCARDED;
                        } else if pdb[t][p].state == PDB_DATA_VALID {
                            pdb[t][p] = PDB_ENTRY_EMPTY;
                        }
                        p += 1;
                    }
                    // Drop held I-cache request if it belongs to this thread (#129).
                    if held_ic_valid && held_ic.tid == t {
                        let slot = (held_ic.txn_id as usize) % PDB_CAP;
                        pdb[t][slot] = PDB_ENTRY_EMPTY;
                        held_ic_valid = false;
                        held_ic = FETCH_TO_ICACHE_REQ_EMPTY;
                    }
                    // Compact PDB head/count: if no Discarded left, reset ring.
                    let mut any_disc = false;
                    let mut c = 0;
                    while c < PDB_CAP {
                        if pdb[t][c].state == PDB_DISCARDED {
                            any_disc = true;
                            break;
                        }
                        c += 1;
                    }
                    if !any_disc {
                        pdb_head[t] = 0;
                        pdb_count[t] = 0;
                    }
                }
                if ci.icache_flush && !held_fl_valid {
                    let mut fl = ICACHE_FLUSH_REQ_EMPTY;
                    fl.valid = true;
                    fl.flush_type = FLUSH_INVALIDATE_ALL;
                    fl.tid = t;
                    held_fl = fl;
                    held_fl_valid = true;
                }
                if ci.interrupt_pending {
                    int_pend[t] = true;
                }
                if ci.clear_interrupt {
                    int_pend[t] = false;
                }
                if ci.trap_pending {
                    trap_pend[t] = true;
                    status[t] = FETCH_STATUS_TRAP_PENDING;
                }
                t += 1;
            }
        }

        // ---- Step 2: Decode squash (Priority 4, skipped if Commit squash already fired) ----
        if let Some(ds) = self.pending_decode_squash.try_consume() {
            if ds.valid && ds.tid < NT && !squashed_tid[ds.tid] {
                let t = ds.tid;
                squashed_tid[t] = true;
                status[t] = FETCH_STATUS_SQUASHING;
                ptr[t] = -1;
                sealed[t] = false;
                peek_rearm[t] = true;
                stages[t][0] = ASSEMBLE_STAGE_EMPTY;
                stages[t][1] = ASSEMBLE_STAGE_EMPTY;
                fq_head[t] = 0;
                fq_count[t] = 0;
                let mut p = 0;
                while p < PDB_CAP {
                    if pdb[t][p].state == PDB_ALLOCATED {
                        pdb[t][p].state = PDB_DISCARDED;
                    } else if pdb[t][p].state == PDB_DATA_VALID {
                        pdb[t][p] = PDB_ENTRY_EMPTY;
                    }
                    p += 1;
                }
                if held_ic_valid && held_ic.tid == t {
                    let slot = (held_ic.txn_id as usize) % PDB_CAP;
                    pdb[t][slot] = PDB_ENTRY_EMPTY;
                    held_ic_valid = false;
                    held_ic = FETCH_TO_ICACHE_REQ_EMPTY;
                }
                let mut any_disc = false;
                let mut c = 0;
                while c < PDB_CAP {
                    if pdb[t][c].state == PDB_DISCARDED {
                        any_disc = true;
                        break;
                    }
                    c += 1;
                }
                if !any_disc {
                    pdb_head[t] = 0;
                    pdb_count[t] = 0;
                }
            }
        }

        // ---- Step 3: Process incoming I-cache responses ----
        for resp in self.pending_icache_resps.drain() {
            let rtid = ((resp.txn_id.wrapping_shr(8)) as usize) % NT;
            let slot = (resp.txn_id as usize) % PDB_CAP;
            if pdb[rtid][slot].state == PDB_ALLOCATED && pdb[rtid][slot].txn_id == resp.txn_id {
                pdb[rtid][slot].state = PDB_DATA_VALID;
                pdb[rtid][slot].data = resp.data;
                pdb[rtid][slot].fault = resp.fault;
                pdb[rtid][slot].fault_addr = resp.fault_addr;
                pdb[rtid][slot].fault_addr2 = resp.fault_addr2;
                pdb[rtid][slot].fault_inst = resp.fault_inst;
            } else if pdb[rtid][slot].state == PDB_DISCARDED
                && pdb[rtid][slot].txn_id == resp.txn_id
            {
                pdb[rtid][slot] = PDB_ENTRY_EMPTY;
            }
        }

        // Advance PDB head past any Freed/Empty slots left by Discarded drains.
        let mut ct = 0;
        while ct < NT {
            while pdb_count[ct] > 0 && pdb[ct][pdb_head[ct]].state == PDB_FREE {
                pdb_head[ct] = pdb_head[ct].wrapping_add(1) % PDB_CAP;
                pdb_count[ct] = pdb_count[ct].wrapping_sub(1);
            }
            ct += 1;
        }

        // ---- Step 4: Per-thread tick (requester + AB0/AB1 stage service + assembly) ----
        let mut ti = 0;
        while ti < NT {
            let tid = rr_ptr.wrapping_add(ti) % NT;
            ti += 1;
            if squashed_tid[tid] {
                continue;
            }
            if status[tid] == FETCH_STATUS_SQUASHING || status[tid] == FETCH_STATUS_TRAP_PENDING {
                status[tid] = FETCH_STATUS_RUNNING;
                trap_pend[tid] = false;
            }

            // 4a. Request next FT from FTQ peek cursor (if #129 hold slot is free).
            if !held_ic_valid {
                let ftq_has_peek = if self.ftq_peek_valid.rdy() {
                    self.ftq_peek_valid.call(tid)
                } else {
                    false
                };
                if peek_rearm[tid] {
                    if ftq_has_peek && self.ftq_peek_reset.rdy() {
                        self.ftq_peek_reset.call(tid);
                        peek_rearm[tid] = false;
                    }
                } else if ftq_has_peek && pdb_count[tid] < PDB_CAP && self.ftq_peek_peek.rdy() {
                    if let Some(ftq_e) = self.ftq_peek_peek.call(tid) {
                        let tail = pdb_head[tid].wrapping_add(pdb_count[tid]) % PDB_CAP;
                        if pdb[tid][tail].state == PDB_FREE {
                            let stamp = pure::stamp_from_ftq(&ftq_e);
                            let vaddr = pure::window_base_of(stamp.start_pc);
                            let txn_id = ((tid as u16).wrapping_shl(8)) | (tail as u16);
                            pdb[tid][tail] = PdbEntry {
                                state: PDB_ALLOCATED,
                                vaddr,
                                txn_id,
                                data: Bits::<512>::ZERO,
                                fault: 0,
                                fault_addr: 0,
                                fault_addr2: 0,
                                fault_inst: 0,
                                stamp,
                            };
                            pdb_count[tid] = pdb_count[tid].wrapping_add(1);
                            perf_allocs = perf_allocs.wrapping_add(1);

                            let vctx = if self.csr_vm_read.rdy() {
                                self.csr_vm_read.call(tid)
                            } else {
                                VM_CONTEXT_M_BARE
                            };
                            held_ic = pure::build_icache_req(vaddr, tid, txn_id, &vctx);
                            held_ic_valid = true;
                            if self.ftq_peek_advance.rdy() {
                                self.ftq_peek_advance.call(tid);
                            }
                            status[tid] = FETCH_STATUS_RUNNING;
                        }
                    }
                }
            }

            // 4b. Fill empty AB0 / AB1 stages from PDB head (raises ftq_pop_head on fill).
            let mut fill_stage = 0;
            while fill_stage < 2 {
                if !stages[tid][fill_stage].valid && pdb_count[tid] > 0 {
                    let h = pdb_head[tid];
                    if pdb[tid][h].state == PDB_DATA_VALID {
                        let ent = pdb[tid][h];
                        stages[tid][fill_stage] = AssembleStage {
                            valid: true,
                            pc: ent.vaddr,
                            data: ent.data,
                            fault: ent.fault,
                            fault_addr: ent.fault_addr,
                            fault_addr2: ent.fault_addr2,
                            fault_inst: ent.fault_inst,
                            stamp: ent.stamp,
                        };
                        pdb[tid][h] = PDB_ENTRY_EMPTY;
                        pdb_head[tid] = pdb_head[tid].wrapping_add(1) % PDB_CAP;
                        pdb_count[tid] = pdb_count[tid].wrapping_sub(1);
                        perf_fills = perf_fills.wrapping_add(1);
                        if self.ftq_pop_head.rdy() {
                            self.ftq_pop_head.call(PopHeadReq {
                                tid,
                                ft_end_pc: ent.stamp.end_pc,
                            });
                        }
                        if fill_stage == 0 && ptr[tid] < 0 {
                            ptr[tid] = pure::start_granule(&ent.stamp, ent.vaddr);
                        }
                    }
                }
                fill_stage += 1;
            }

            // 4c. Assemble instructions from AB0 (with AB0->AB1 straddle) into thread FQ.
            let mut ab0_used = false;
            if stages[tid][0].valid && !sealed[tid] && fq_count[tid] < FQ_CAP {
                let ab0 = stages[tid][0];
                if ab0.fault != 0 {
                    let tail = fq_head[tid].wrapping_add(fq_count[tid]) % FQ_CAP;
                    // A fetch fault's tval is the faulting instruction's VA. The
                    // I-cache request (and therefore `ab0.fault_addr`) is issued at
                    // the FT_SIZE-aligned window base, which can be lower than the
                    // first fetched instruction, so report the FT start PC instead.
                    fq_data[tid][tail] = pure::build_fault_inst(
                        tid,
                        ab0.stamp.start_pc,
                        ab0.fault as u64,
                        ab0.stamp.start_pc,
                        ab0.fault_addr2,
                        ab0.fault_inst,
                        &ab0.stamp,
                    );
                    fq_count[tid] = fq_count[tid].wrapping_add(1);
                    sealed[tid] = true;
                    ab0_used = true;
                    wrote_to_tb = true;
                } else {
                    let misa_c = if self.csr_read.rdy() {
                        (self.csr_read.call((tid, 0x301)).wrapping_shr(2) & 1) as u8
                    } else {
                        1
                    };
                    if ptr[tid] < 0 {
                        ptr[tid] = pure::start_granule(&ab0.stamp, ab0.pc);
                    }
                    let mut assembled = 0usize;
                    while assembled < W && fq_count[tid] < FQ_CAP {
                        let g = ptr[tid] as usize;
                        if g >= WINDOW_GRANULES {
                            ab0_used = true;
                            break;
                        }
                        let pc = ab0.pc.wrapping_add((g as u64).wrapping_mul(2));
                        if ab0.stamp.end_pc > 0 && pc >= ab0.stamp.end_pc {
                            ab0_used = true;
                            break;
                        }
                        if misa_c == 0 && (pc & 0x3) == 0x2 {
                            let tail = fq_head[tid].wrapping_add(fq_count[tid]) % FQ_CAP;
                            fq_data[tid][tail] = pure::build_fault_inst(
                                tid,
                                pc,
                                FAULT_MISALIGNED_FETCH,
                                pc,
                                0,
                                0,
                                &ab0.stamp,
                            );
                            fq_count[tid] = fq_count[tid].wrapping_add(1);
                            sealed[tid] = true;
                            ab0_used = true;
                            wrote_to_tb = true;
                            break;
                        }

                        let hw0 = pure::read_hw(ab0.data, g);
                        let is_rvc = (hw0 & 0x3) != 0x3;
                        let (mach, inst_size, next_g, straddled) = if is_rvc {
                            (hw0 as u32, 2u8, g.wrapping_add(1), false)
                        } else if g.wrapping_add(1) < WINDOW_GRANULES {
                            let hw1 = pure::read_hw(ab0.data, g.wrapping_add(1));
                            let word = ((hw1 as u32).wrapping_shl(16)) | (hw0 as u32);
                            (word, 4u8, g.wrapping_add(2), false)
                        } else if stages[tid][1].valid {
                            if stages[tid][1].fault != 0 {
                                // The high half of this straddling instruction lives in
                                // the next window, which faulted: report a fetch fault
                                // for this instruction with tval = the faulting access
                                // (the high half's VA).
                                let tail = fq_head[tid].wrapping_add(fq_count[tid]) % FQ_CAP;
                                fq_data[tid][tail] = pure::build_fault_inst(
                                    tid,
                                    pc,
                                    stages[tid][1].fault as u64,
                                    stages[tid][1].pc,
                                    stages[tid][1].fault_addr2,
                                    stages[tid][1].fault_inst,
                                    &ab0.stamp,
                                );
                                fq_count[tid] = fq_count[tid].wrapping_add(1);
                                sealed[tid] = true;
                                ab0_used = true;
                                wrote_to_tb = true;
                                break;
                            }
                            // Cross-window straddle: low half from AB0[15], high half from AB1[0].
                            let hw1 = pure::read_hw(stages[tid][1].data, 0);
                            let word = ((hw1 as u32).wrapping_shl(16)) | (hw0 as u32);
                            (word, 4u8, { let wg = WINDOW_GRANULES; wg.wrapping_add(1) }, true)
                        } else {
                            // Wait for AB1 to arrive.
                            break;
                        };

                        let end_pc_of_inst = pc.wrapping_add(inst_size as u64);
                        // ADR-0051: last 2 bytes of a straddling 32-bit instruction live in AB1[0],
                        // so AB1's FTQ stamp owns its branch prediction and terminal slot.
                        let inst_stamp = if straddled {
                            stages[tid][1].stamp
                        } else {
                            ab0.stamp
                        };
                        let last2_pc = pc.wrapping_add(if inst_size == 4 { 2 } else { 0 });
                        let at_term = match inst_stamp.term_slot {
                            Some(ts) => {
                                let inst_slot = if last2_pc >= inst_stamp.window_base {
                                    (last2_pc.wrapping_sub(inst_stamp.window_base).wrapping_shr(1)) as u8
                                } else {
                                    0
                                };
                                inst_slot == ts
                            }
                            None => inst_stamp.end_pc > 0 && end_pc_of_inst >= inst_stamp.end_pc,
                        };

                        let tail = fq_head[tid].wrapping_add(fq_count[tid]) % FQ_CAP;
                        fq_data[tid][tail] =
                            pure::build_inst(tid, pc, mach, inst_size, &inst_stamp, at_term);
                        fq_count[tid] = fq_count[tid].wrapping_add(1);
                        assembled = assembled.wrapping_add(1);
                        wrote_to_tb = true;

                        if straddled {
                            perf_straddles = perf_straddles.wrapping_add(1);
                            ab0_used = true;
                            if at_term
                                || (inst_stamp.end_pc > 0 && end_pc_of_inst >= inst_stamp.end_pc)
                            {
                                // Straddling terminal branch also terminates AB1 at slot 0.
                                stages[tid][1] = ASSEMBLE_STAGE_EMPTY;
                                ptr[tid] = -1;
                            } else {
                                ptr[tid] = 1; // already consumed granule 0 of AB1
                            }
                            break;
                        }
                        if at_term
                            || (ab0.stamp.end_pc > 0 && end_pc_of_inst >= ab0.stamp.end_pc)
                            || next_g >= WINDOW_GRANULES
                        {
                            ab0_used = true;
                            ptr[tid] = -1;
                            break;
                        }
                        ptr[tid] = next_g as i32;
                    }
                }
            }

            // 4d. Shift AB1 -> AB0 when AB0 is consumed.
            if ab0_used {
                stages[tid][0] = stages[tid][1];
                stages[tid][1] = ASSEMBLE_STAGE_EMPTY;
                if stages[tid][0].valid && ptr[tid] < 0 {
                    ptr[tid] = pure::start_granule(&stages[tid][0].stamp, stages[tid][0].pc);
                } else if !stages[tid][0].valid {
                    ptr[tid] = -1;
                }
            }
        }

        if NT > 1 {
            rr_ptr = rr_ptr.wrapping_add(1) % NT;
        }

        // ---- Step 5: Pull-model drain to Decode (Spec Change 7) ----
        if let Some(dreq) = self.pending_decode_drain.try_consume() {
            if dreq.tid_sel_valid && dreq.tid_sel < NT && self.fetch_to_decode.rdy() {
                let dtid = dreq.tid_sel;
                if fq_count[dtid] > 0 {
                    let mut out = FetchToDecodeReq::<W, NT> {
                        valid: [false; W],
                        insts: [DYN_INST_FD_EMPTY; W],
                        size: 0,
                        tid: dtid,
                        tid_sel: dtid,
                        tid_sel_valid: true,
                        tid_not_empty: [false; NT],
                        tid_count: [0; NT],
                        tid_not_full: [true; NT],
                    };
                    let mut n = 0usize;
                    while n < W && fq_count[dtid] > 0 {
                        let mut inst = fq_data[dtid][fq_head[dtid]];
                        fq_head[dtid] = fq_head[dtid].wrapping_add(1) % FQ_CAP;
                        fq_count[dtid] = fq_count[dtid].wrapping_sub(1);
                        inst.seqnum = seq_ctr;
                        seq_ctr = seq_ctr.wrapping_add(1);
                        out.insts[n] = inst;
                        out.valid[n] = true;
                        n = n.wrapping_add(1);
                        wrote_to_tb = true;
                    }
                    out.size = n;
                    let mut k = 0;
                    while k < NT {
                        out.tid_not_empty[k] = fq_count[k] > 0;
                        out.tid_count[k] = fq_count[k];
                        out.tid_not_full[k] = fq_count[k] < FQ_CAP;
                        k += 1;
                    }
                    self.fetch_to_decode.call(out);
                }
            }
        }

        // ---- Step 6: Dispatch persistent #129 I-cache req & Q12 fence.i flush ----
        if held_ic_valid && self.icache_req.rdy() {
            self.icache_req.call(held_ic);
            held_ic_valid = false;
            held_ic = FETCH_TO_ICACHE_REQ_EMPTY;
        }
        if held_fl_valid && self.icache_flush.rdy() {
            self.icache_flush.call(held_fl);
            held_fl_valid = false;
            held_fl = ICACHE_FLUSH_REQ_EMPTY;
        }

        self.next_step.set(FetchStepDelta {
            seq_num_counter: seq_ctr,
            rr_ptr,
            wrote_to_tb,
            status,
            ptr,
            assembly_sealed: sealed,
            peek_rearm,
            interrupt_pending: int_pend,
            trap_pending: trap_pend,
            stages,
            pdb,
            pdb_head,
            pdb_count,
            fq_data,
            fq_head,
            fq_count,
            held_icache_req_valid: held_ic_valid,
            held_icache_req: held_ic,
            held_flush_valid: held_fl_valid,
            held_flush: held_fl,
            perf_pdb_allocs: perf_allocs,
            perf_ab_fills: perf_fills,
            perf_straddle_emitted: perf_straddles,
        });
    }

    #[commit]
    pub fn commit(&mut self) {
        if let Some(d) = self.next_step.try_consume() {
            self.state_seq_num_counter = d.seq_num_counter;
            self.state_rr_ptr = d.rr_ptr;
            self.state_wrote_to_tb = d.wrote_to_tb;
            self.state_status = d.status;
            self.state_ptr = d.ptr;
            self.state_assembly_sealed = d.assembly_sealed;
            self.state_peek_rearm = d.peek_rearm;
            self.state_interrupt_pending = d.interrupt_pending;
            self.state_trap_pending = d.trap_pending;
            self.state_stages = d.stages;
            self.state_pdb = d.pdb;
            self.state_pdb_head = d.pdb_head;
            self.state_pdb_count = d.pdb_count;
            self.state_fq_data = d.fq_data;
            self.state_fq_head = d.fq_head;
            self.state_fq_count = d.fq_count;
            self.state_held_icache_req_valid = d.held_icache_req_valid;
            self.state_held_icache_req = d.held_icache_req;
            self.state_held_flush_valid = d.held_flush_valid;
            self.state_held_flush = d.held_flush;
            self.state_perf_pdb_allocs = d.perf_pdb_allocs;
            self.state_perf_ab_fills = d.perf_ab_fills;
            self.state_perf_straddle_emitted = d.perf_straddle_emitted;
        }
    }
}
