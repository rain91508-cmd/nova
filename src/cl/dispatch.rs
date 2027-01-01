//! DispatchCL: IEW Dispatch stage, converted from `dispatch_cl.py`.
//!
//! Architecture & invariants:
//! - Receives renamed bundles via `rename_to_iew` (`vis = bypass`), maintains
//!   per-thread fixed-capacity FIFOs (`FIFO_CAP = 2 * RENAME_W`) and 4-state
//!   FSMs (`FSM_IDLE` / `FSM_RUNNING` / `FSM_BLOCKED` / `FSM_SQUASHING`).
//! - P7-D4 position-domain squash drain (`ic_squash`): keeps entries with
//!   `alloc_no <= boundary_pos` (in-ROB correct-path) and drops younger entries.
//! - Round-robin thread selection with check-before-insert:
//!   * Per-cluster IQ free-count query (`iq_free_count[cluster]`) minus
//!     in-batch reservations (`MemIQ` stores cost 2 slots, all others cost 1).
//!   * ADR-0041 FENCE (`SystemFence` / `SystemFenceI`) and plain-acquire-load
//!     SQ barrier placeholder allocation.
//!   * P5 malformed `mem_size` gate (`!(1|2|4|8|64)`) stamps illegal-instruction
//!     fault (`mcause = 2`, `fault_addr = static_opcode`) and skips LSQ insert.
//! - ADR-0033 batched per-cluster `iq_dispatch`, intra-batch shadow map for
//!   same-cycle producer resolution, `sb_get_producer` / `sb_set_producer`,
//!   and per-source `iq_set_dependency`.
//! - W4 `up_bc_contribute` reports `iew_block` / `iew_unblock`.
//! - Vector accept budget (LSQv2 Block §2.3, VectorLSQ §1.1):
//!   at most `VLOAD_PORTS` vector load+store uops insert into the
//!   LSQ per dispatch cycle, shared across directions and threads;
//!   a further vector uop is held at the FIFO head (`FSM_BLOCKED`)
//!   for the next cycle, with younger instructions behind it.

use crate::cl::params::{
    CLUSTER_MEM, MAX_DEST_REGS, MAX_SRC_REGS, MAX_THREADS, MAX_WIDTH, NUM_CLUSTERS,
    VLOAD_PORTS,
};

// The dispatch-side budget and the LSQ-side accept bound are the
// one Block §2.3 `VLoadPorts` value stated in two parameter homes;
// they must not drift apart.
const _: () = assert!(
    VLOAD_PORTS == crate::cl::lsq_v2::config::VLOAD_PORTS,
    "VLoadPorts: dispatch budget and LSQ accept bound disagree"
);
use crate::cl::types::{
    DispatchBackwardContrib, DispatchSquashReq, IQDepReq, IQDispatchBatchReq, IQDispatchBatchResp,
    LSQInsertLoadReq, LSQInsertStoreReq, RenameInstRecord, RenameToIEWReq,
    IQ_DISPATCH_BATCH_REQ_EMPTY, IQ_DISPATCH_REQ_EMPTY, RENAME_INST_RECORD_EMPTY,
};
use ratchet::{cl_component, cl_impl, Caller, ClTrace, Pending, PendingBatch, ProbeVal};

pub const FSM_IDLE: u8 = 0;
pub const FSM_RUNNING: u8 = 1;
pub const FSM_BLOCKED: u8 = 2;
pub const FSM_SQUASHING: u8 = 3;

#[derive(Clone, Copy, Debug, ClTrace)]
struct DispatchStepDelta<const NT: usize, const W: usize> {
    pushed_count: usize,
    pushed_insts: [RenameInstRecord; W],
    pushed_tids: [usize; W],
    drain_all: [bool; NT],
    drain_seqnum: [ProbeVal<u64>; NT],
    drain_pos: [i64; NT],
    pops: [usize; NT],
    fsm_next: [Option<u8>; NT],
    next_rr_tid: usize,
}

#[ratchet::cl_pure]
pub mod pure {
    use crate::cl::params::{
        CLUSTER_BASE_BRANCH, CLUSTER_BASE_FLOAT, CLUSTER_BASE_INT, CLUSTER_BASE_MEM,
        CLUSTER_BASE_VECTOR, CLUSTER_BRANCH, CLUSTER_FLOAT, CLUSTER_INT, CLUSTER_MEM,
        CLUSTER_VECTOR, MAX_DEST_REGS, MAX_SRC_REGS,
    };
    use crate::cl::types::{
        IQDispatchReq, InstCategory, InstSnapshot, RenameInstRecord, FAULT_ILLEGAL_INSTRUCTION,
        INST_SNAPSHOT_EMPTY, IQ_DISPATCH_REQ_EMPTY,
    };

    /// FE-10 per-cluster per-cycle insert cap (Int 6, FP 4, Branch 3, Vector 4, Mem 6).
    pub fn cluster_insert_cap(cluster_id: usize) -> usize {
        if cluster_id == CLUSTER_INT {
            crate::cl::params::INT_INSERT_WIDTH
        } else if cluster_id == CLUSTER_FLOAT {
            crate::cl::params::FP_INSERT_WIDTH
        } else if cluster_id == CLUSTER_BRANCH {
            crate::cl::params::BRANCH_INSERT_WIDTH
        } else if cluster_id == CLUSTER_VECTOR {
            crate::cl::params::VECTOR_INSERT_WIDTH
        } else {
            crate::cl::params::MEM_INSERT_WIDTH
        }
    }

    pub fn cluster_for_category(cat: InstCategory) -> usize {
        match cat {
            InstCategory::Branch
            | InstCategory::JumpJal
            | InstCategory::JumpJalr
            | InstCategory::JumpCj
            | InstCategory::JumpCjr
            | InstCategory::SystemPriv => CLUSTER_BRANCH,
            InstCategory::FpuRr
            | InstCategory::FpuRi
            | InstCategory::FpuFma
            | InstCategory::FpuCompare
            | InstCategory::FpuFloatToInt
            | InstCategory::FpuIntToFloat
            | InstCategory::FpuFli => CLUSTER_FLOAT,
            InstCategory::VecAluVv | InstCategory::VecExtractToScalar => CLUSTER_VECTOR,
            InstCategory::LsuIntLoad
            | InstCategory::LsuIntStore
            | InstCategory::LsuFloatLoad
            | InstCategory::LsuFloatStore
            | InstCategory::LsuAtomic
            | InstCategory::LsuLrSc
            | InstCategory::VecLsuUnitStrideLoad
            | InstCategory::VecLsuUnitStrideStore => CLUSTER_MEM,
            _ => CLUSTER_INT,
        }
    }

    pub fn cluster_base(cluster_id: usize) -> usize {
        if cluster_id == CLUSTER_INT {
            CLUSTER_BASE_INT
        } else if cluster_id == CLUSTER_FLOAT {
            CLUSTER_BASE_FLOAT
        } else if cluster_id == CLUSTER_BRANCH {
            CLUSTER_BASE_BRANCH
        } else if cluster_id == CLUSTER_VECTOR {
            CLUSTER_BASE_VECTOR
        } else if cluster_id == CLUSTER_MEM {
            CLUSTER_BASE_MEM
        } else {
            CLUSTER_BASE_INT
        }
    }

    pub fn is_fence_category(cat: InstCategory) -> bool {
        cat == InstCategory::SystemFence || cat == InstCategory::SystemFenceI
    }

    pub fn is_valid_mem_size(sz: u8) -> bool {
        sz == 1 || sz == 2 || sz == 4 || sz == 8 || sz == 64
    }

    /// Build `IQDispatchReq` from `RenameInstRecord` (applying P5 malformed `mem_size` gate).
    pub fn decode_imm(mach: u32, cat: InstCategory) -> i64 {
        match cat {
            InstCategory::IntAluRi
            | InstCategory::JumpJalr
            | InstCategory::LsuIntLoad
            | InstCategory::LsuFloatLoad => ((mach as i32) >> 20) as i64,
            InstCategory::LsuIntStore | InstCategory::LsuFloatStore => {
                let hi = (mach.wrapping_shr(25) & 0x7F) as i32;
                let lo = (mach.wrapping_shr(7) & 0x1F) as i32;
                let raw = (hi << 5) | lo;
                ((raw << 20) >> 20) as i64
            }
            InstCategory::Branch => {
                let b12 = (mach.wrapping_shr(31) & 1) as i32;
                let b11 = (mach.wrapping_shr(7) & 1) as i32;
                let b10_5 = (mach.wrapping_shr(25) & 0x3F) as i32;
                let b4_1 = (mach.wrapping_shr(8) & 0xF) as i32;
                let raw = (b12 << 12) | (b11 << 11) | (b10_5 << 5) | (b4_1 << 1);
                ((raw << 19) >> 19) as i64
            }
            InstCategory::LuiAuipc => ((mach & 0xFFFF_F000) as i32) as i64,
            InstCategory::JumpJal => {
                let b20 = (mach.wrapping_shr(31) & 1) as i32;
                let b19_12 = (mach.wrapping_shr(12) & 0xFF) as i32;
                let b11 = (mach.wrapping_shr(20) & 1) as i32;
                let b10_1 = (mach.wrapping_shr(21) & 0x3FF) as i32;
                let raw = (b20 << 20) | (b19_12 << 12) | (b11 << 11) | (b10_1 << 1);
                ((raw << 11) >> 11) as i64
            }
            _ => 0,
        }
    }

    pub fn build_iq_req(rec: RenameInstRecord) -> (IQDispatchReq, bool) {
        let malformed = (rec.is_load || rec.is_store) && !is_valid_mem_size(rec.mem_size);
        let mut inst: InstSnapshot = INST_SNAPSHOT_EMPTY;
        inst.category = rec.category;
        inst.special_class = rec.special_class;
        inst.mach_inst = rec.static_opcode;
        inst.imm = decode_imm(rec.static_opcode, rec.category);
        inst.is_acquire = rec.is_acquire;
        inst.is_atomic = rec.is_atomic;
        inst.is_control = rec.is_control;
        inst.is_floating = rec.is_floating;
        inst.uop_idx = rec.uop_idx;
        inst.is_last_uop = rec.is_last_uop;
        inst.vec_uop = rec.vec_uop;
        inst.vec_uop_count = rec.vec_uop_count;
        inst.is_lr = rec.is_lr;
        inst.is_release = rec.is_release;
        inst.is_sc = rec.is_sc;
        inst.seqnum = rec.seqnum;
        inst.tid = rec.tid;
        inst.rob_idx = rec.rob_idx;
        inst.rob_gen = rec.rob_gen;
        inst.alloc_no = rec.alloc_no;
        inst.phys_src_reg = rec.phys_src_reg;
        inst.phys_dest_reg = rec.phys_dest_reg;
        inst.phys_mask_reg = rec.phys_mask_reg;
        if rec.num_dests > 0 {
            inst.phys_old_dest_reg = rec.phys_old_dest_reg[0];
        }
        inst.num_src_regs = if rec.num_srcs > MAX_SRC_REGS {
            MAX_SRC_REGS
        } else {
            rec.num_srcs
        };
        inst.num_dest_regs = if rec.num_dests > MAX_DEST_REGS {
            MAX_DEST_REGS
        } else {
            rec.num_dests
        };
        inst.pc = rec.pc;
        let sz_u64 = if rec.inst_size == 0 {
            4u64
        } else {
            rec.inst_size as u64
        };
        inst.npc = rec.pc.wrapping_add(sz_u64);
        inst.pred_target = if rec.pred_pc != 0 {
            rec.pred_pc
        } else {
            inst.npc
        };
        if rec.fault != 0 {
            inst.fault = rec.fault;
            inst.fault_addr = rec.fault_addr;
            inst.fault_addr2 = rec.fault_addr2;
            inst.fault_inst = rec.fault_inst;
        } else if malformed {
            inst.fault = FAULT_ILLEGAL_INSTRUCTION;
            inst.fault_addr = rec.static_opcode as u64;
        }

        let mut req = IQ_DISPATCH_REQ_EMPTY;
        req.inst = inst;
        req.num_src_regs = inst.num_src_regs;
        req.num_dest_regs = inst.num_dest_regs;
        req.phys_src_reg = rec.phys_src_reg;
        req.phys_dest_reg = rec.phys_dest_reg;
        req.ready_src_idx = rec.src_ready;
        req.is_load = rec.is_load;
        req.is_store = rec.is_store;
        req.is_atomic = rec.is_atomic;
        req.is_sc = rec.is_sc;
        req.sre_id = rec.sre_id;
        (req, malformed)
    }
}

#[cl_component]
pub struct DispatchCL<
    const NT: usize = MAX_THREADS,
    const W: usize = MAX_WIDTH,
    const FIFO_CAP: usize = { 2 * MAX_WIDTH },
> {
    // Per-thread dispatch FIFOs + FSM + squash boundary + RR pointer.
    #[state(default = [[RENAME_INST_RECORD_EMPTY; FIFO_CAP]; NT])]
    pub state_fifos: [[RenameInstRecord; FIFO_CAP]; NT],
    #[state(default = [0; NT])]
    pub state_fifo_len: [usize; NT],
    #[state(default = [FSM_RUNNING; NT])]
    pub state_fsm: [u8; NT],
    #[state(default = [ProbeVal::new(0); NT])]
    pub state_squash_boundary: [ProbeVal<u64>; NT],
    #[state(default = 0)]
    pub state_rr_tid: usize,
    #[state(default = [false; NT])]
    pub state_was_blocked: [bool; NT],

    // Layer 1 inputs (`vis = bypass` for same-cycle dispatch visibility).
    #[pending(vis = bypass)]
    pending_rename_req: Pending<RenameToIEWReq>,
    #[pending(vis = bypass)]
    pending_squash: PendingBatch<DispatchSquashReq, NT>,

    // Layer 2-4 -> Layer 5 delta.
    #[pending]
    next_step: Pending<DispatchStepDelta<NT, W>>,

    // Caller ports wired by IEWCL or testbench.
    #[caller]
    pub iq_dispatch: [Caller<IQDispatchBatchReq, IQDispatchBatchResp>; NUM_CLUSTERS],
    #[caller]
    pub iq_free_count: [Caller<(), usize>; NUM_CLUSTERS],
    #[caller]
    pub lsq_insert_load: Caller<LSQInsertLoadReq, usize>,
    #[caller]
    pub lsq_insert_store: Caller<LSQInsertStoreReq, usize>,
    #[caller]
    pub lsq_mb_free: Caller<(), usize>,
    #[caller]
    pub lsq_psq_free: Caller<(), usize>,
    #[caller]
    pub sb_set_producer: Caller<(usize, usize, u16), ()>,
    #[caller]
    pub sb_get_producer: Caller<usize, (bool, usize, u16)>,
    #[caller]
    pub iq_set_dependency: Caller<IQDepReq, ()>,
    #[caller]
    pub bc_contribution: Caller<DispatchBackwardContrib<NT>, ()>,
}

impl<const NT: usize, const W: usize, const FIFO_CAP: usize> DispatchCL<NT, W, FIFO_CAP> {
    pub fn construct() -> Self {
        assert!(NT >= 1 && W >= 1 && W <= MAX_WIDTH);
        assert!(
            FIFO_CAP >= 2 * W,
            "DispatchCL: FIFO_CAP ({FIFO_CAP}) must be >= 2 * W ({})",
            2 * W
        );
        Self::cl_new()
    }
}

#[cl_impl]
impl<const NT: usize, const W: usize, const FIFO_CAP: usize> DispatchCL<NT, W, FIFO_CAP> {
    fn rename_space_ok(&self) -> bool {
        let mut tid = 0;
        while tid < NT {
            if self.state_fifo_len[tid] >= FIFO_CAP {
                return false;
            }
            tid += 1;
        }
        true
    }

    #[callee(rdy = !self.pending_rename_req.valid() && self.rename_space_ok(), vis = bypass)]
    pub fn rename_to_iew(&mut self, req: RenameToIEWReq) {
        self.pending_rename_req.set(req);
    }

    #[callee(vis = bypass)]
    pub fn ic_squash(&mut self, req: DispatchSquashReq) {
        if req.tid < NT {
            self.pending_squash.push(req);
        }
    }

    /// Main dispatch step: accept rename bundle, apply P7-D4 squash filter,
    /// round-robin select, LSQ insert, per-cluster batched `iq_dispatch`,
    /// and ADR-0033 producer/dependency wiring.
    #[once]
    pub fn up_process(&mut self) {
        // 1. Consume same-cycle rename bundle into pushed buffer.
        let mut pushed_count = 0usize;
        let mut pushed_insts = [RENAME_INST_RECORD_EMPTY; W];
        let mut pushed_tids = [0usize; W];
        if let Some(req) = self.pending_rename_req.try_consume() {
            let mut i = 0;
            while i < W && i < req.size {
                if req.valid[i] {
                    let rec = req.insts[i];
                    if rec.tid < NT {
                        pushed_insts[pushed_count] = rec;
                        pushed_tids[pushed_count] = rec.tid;
                        pushed_count = pushed_count.wrapping_add(1);
                    }
                }
                i += 1;
            }
        }

        // 2. Consume same-cycle squashes (P7-D4 position-domain drain).
        let mut drain_all = [false; NT];
        let mut drain_seqnum = [ProbeVal::new(0u64); NT];
        let mut drain_pos = [0i64; NT];
        let mut fsm_next: [Option<u8>; NT] = [None; NT];
        for sq in self.pending_squash.drain() {
            if sq.tid < NT {
                drain_all[sq.tid] = true;
                drain_seqnum[sq.tid] = sq.seqnum;
                drain_pos[sq.tid] = sq.boundary_pos;
                fsm_next[sq.tid] = Some(FSM_RUNNING);
            }
        }

        // 3. Build per-thread dispatch views (state_fifos + pushed, P7-D4 filtered).
        let mut views = [[RENAME_INST_RECORD_EMPTY; W]; NT];
        let mut view_counts = [0usize; NT];
        let mut tid = 0;
        while tid < NT {
            let mut cnt = 0usize;
            let mut ei = 0;
            while ei < self.state_fifo_len[tid] && cnt < W {
                let entry = self.state_fifos[tid][ei];
                if !drain_all[tid] || entry.alloc_no <= drain_pos[tid] {
                    views[tid][cnt] = entry;
                    cnt = cnt.wrapping_add(1);
                }
                ei += 1;
            }
            let mut pi = 0;
            while pi < pushed_count && cnt < W {
                if pushed_tids[pi] == tid {
                    let entry = pushed_insts[pi];
                    if !drain_all[tid] || entry.alloc_no <= drain_pos[tid] {
                        views[tid][cnt] = entry;
                        cnt = cnt.wrapping_add(1);
                    }
                }
                pi += 1;
            }
            view_counts[tid] = cnt;
            tid += 1;
        }

        // 4. Phase A: round-robin collect dispatchable instructions + LSQ inserts.
        let mut batch_cluster_slots = [0usize; NUM_CLUSTERS];
        let mut batch_cluster_inserts = [0usize; NUM_CLUSTERS];
        let mut pops = [0usize; NT];
        let mut dispatched_count = 0usize;
        let start_tid = self.state_rr_tid;

        let mut batch_tids = [0usize; W];
        let mut batch_clusters = [0usize; W];
        let mut batch_reqs = [IQ_DISPATCH_REQ_EMPTY; W];
        let mut batch_count = 0usize;
        let mb_free_init = self.lsq_mb_free.call(());
        let psq_free_init = self.lsq_psq_free.call(());
        let mut batch_vec_loads = 0usize;
        // Shared vector accept budget for this dispatch cycle
        // (Block §2.3): vector load and store uops both count,
        // across all threads in the batch.
        let mut batch_vec_accepts = 0usize;
        let mut batch_psq_credits = 0usize;

        let mut offset = 0;
        while offset < NT && dispatched_count < W {
            let cur_tid = start_tid.wrapping_add(offset) % NT;
            let cur_fsm = self.state_fsm[cur_tid];
            if cur_fsm != FSM_IDLE && cur_fsm != FSM_SQUASHING && view_counts[cur_tid] > 0 {
                let mut vidx = 0;
                while vidx < view_counts[cur_tid] && dispatched_count < W {
                    let rec = views[cur_tid][vidx];
                    let (mut iq_req, malformed) = pure::build_iq_req(rec);
                    let is_fence = pure::is_fence_category(rec.category);
                    let is_aq_plain_load = rec.is_load && !rec.is_store && rec.is_acquire;

                    let need_mb = rec.is_load && rec.vec_uop.isvec;
                    let psq_need = if rec.is_store {
                        if rec.vec_uop.isvec {
                            if rec.vec_uop.ns_ls_elem > 0 { rec.vec_uop.ns_ls_elem as usize } else { 16usize }
                        } else {
                            2usize
                        }
                    } else {
                        0usize
                    };
                    // A vector uop that will insert into the LSQ
                    // consumes one shared accept slot this cycle;
                    // a malformed record inserts nothing and
                    // consumes none.
                    let is_vec_accept =
                        (rec.is_load || rec.is_store) && rec.vec_uop.isvec && !malformed;
                    let vec_accept_blocked = is_vec_accept && batch_vec_accepts >= VLOAD_PORTS;
                    let load_blocked = rec.is_load
                        && (!self.lsq_insert_load.rdy()
                            || (need_mb && mb_free_init <= batch_vec_loads));
                    let store_blocked = (rec.is_store || is_fence || is_aq_plain_load)
                        && (!self.lsq_insert_store.rdy()
                            || (psq_need > 0 && psq_free_init < batch_psq_credits.wrapping_add(psq_need)));

                    let cid = pure::cluster_for_category(rec.category);
                    let target_free = self.iq_free_count[cid].call(());
                    // C14a (Dispatch §2): a memory batch requires at least two free slots at its start.
                    let mem_batch_min_blocked =
                        cid == CLUSTER_MEM && batch_cluster_inserts[cid] == 0 && target_free < 2;
                    let slot_cost = if cid == CLUSTER_MEM && rec.is_store {
                        2usize
                    } else {
                        1usize
                    };
                    let avail = target_free.saturating_sub(batch_cluster_slots[cid]);
                    let cap = pure::cluster_insert_cap(cid);
                    let iq_blocked = mem_batch_min_blocked
                        || avail < slot_cost
                        || batch_cluster_slots[cid].wrapping_add(slot_cost) > cap
                        || batch_cluster_inserts[cid] >= cap
                        || !self.iq_dispatch[cid].rdy();

                    if vec_accept_blocked || load_blocked || store_blocked || iq_blocked {
                        if cur_fsm == FSM_RUNNING {
                            fsm_next[cur_tid] = Some(FSM_BLOCKED);
                        }
                        break;
                    }
                    if cur_fsm == FSM_BLOCKED {
                        fsm_next[cur_tid] = Some(FSM_RUNNING);
                    }

                    batch_cluster_slots[cid] = batch_cluster_slots[cid].wrapping_add(slot_cost);
                    batch_cluster_inserts[cid] = batch_cluster_inserts[cid].wrapping_add(1);
                    if need_mb {
                        batch_vec_loads = batch_vec_loads.wrapping_add(1);
                    }
                    if is_vec_accept {
                        batch_vec_accepts = batch_vec_accepts.wrapping_add(1);
                    }
                    if psq_need > 0 {
                        batch_psq_credits = batch_psq_credits.wrapping_add(psq_need);
                    }

                    // LSQ inserts (store first so AMO can carry sq_idx into LQ).
                    let mut sq_idx_opt: Option<usize> = None;
                    if rec.is_store && !malformed {
                        let dest_valid = rec.num_dests > 0 && rec.is_sc;
                        let dest_phys = if dest_valid {
                            rec.phys_dest_reg[0].flat_index
                        } else {
                            0
                        };
                        let sidx = self.lsq_insert_store.call(LSQInsertStoreReq {
                            seqnum: rec.seqnum,
                            tid: cur_tid,
                            pc: rec.pc,
                            rob_idx: rec.rob_idx,
                            rob_gen: rec.rob_gen,
                            alloc_no: rec.alloc_no,
                            dispatch_slot: vidx,
                            is_atomic: rec.is_atomic,
                            mem_size: rec.mem_size,
                            is_sc: rec.is_sc,
                            is_release: rec.is_release,
                            is_acquire: rec.is_acquire,
                            barrier: rec.is_release || rec.is_acquire,
                            is_fence_store: false,
                            cache_maintenance: rec.cbo_type != 0,
                            cbo_type: rec.cbo_type,
                            force_virt: rec.force_virt,
                            dest_phys_reg: dest_phys,
                            dest_valid,
                            amo_op: rec.amo_op,
                            vec_uop: rec.vec_uop,
                            cluster_id: cid,
                            iq_local_id: 0,
                        });
                        sq_idx_opt = Some(sidx);
                        iq_req.sq_idx = Some(sidx);
                    }
                    if is_fence {
                        let sidx = self.lsq_insert_store.call(LSQInsertStoreReq {
                            seqnum: rec.seqnum,
                            tid: cur_tid,
                            pc: rec.pc,
                            rob_idx: rec.rob_idx,
                            rob_gen: rec.rob_gen,
                            alloc_no: rec.alloc_no,
                            dispatch_slot: vidx,
                            is_atomic: false,
                            mem_size: 0,
                            is_sc: false,
                            is_release: false,
                            is_acquire: false,
                            barrier: true,
                            is_fence_store: true,
                            cache_maintenance: false,
                            cbo_type: 0,
                            force_virt: false,
                            dest_phys_reg: 0,
                            dest_valid: false,
                            amo_op: 0,
                            vec_uop: crate::cl::lsq_v2::types::VEC_LSQ_UOP_EMPTY,
                            cluster_id: cid,
                            iq_local_id: 0,
                        });
                        sq_idx_opt = Some(sidx);
                        iq_req.sq_idx = Some(sidx);
                    }
                    if rec.is_load && !malformed {
                        let dest_valid = rec.num_dests > 0;
                        let dest_phys = if dest_valid {
                            rec.phys_dest_reg[0].flat_index
                        } else {
                            0
                        };
                        let mut load_sq_idx = sq_idx_opt;
                        if is_aq_plain_load {
                            let ps = self.lsq_insert_store.call(LSQInsertStoreReq {
                                seqnum: rec.seqnum,
                                tid: cur_tid,
                                pc: rec.pc,
                                rob_idx: rec.rob_idx,
                                rob_gen: rec.rob_gen,
                                alloc_no: rec.alloc_no,
                                dispatch_slot: vidx,
                                is_atomic: false,
                                mem_size: 0,
                                is_sc: false,
                                is_release: false,
                                is_acquire: false,
                                barrier: true,
                                is_fence_store: true,
                                cache_maintenance: false,
                                cbo_type: 0,
                                force_virt: false,
                                dest_phys_reg: 0,
                                dest_valid: false,
                                amo_op: 0,
                                vec_uop: crate::cl::lsq_v2::types::VEC_LSQ_UOP_EMPTY,
                                cluster_id: cid,
                                iq_local_id: 0,
                            });
                            load_sq_idx = Some(ps);
                        }
                        let lidx = self.lsq_insert_load.call(LSQInsertLoadReq {
                            seqnum: rec.seqnum,
                            tid: cur_tid,
                            pc: rec.pc,
                            rob_idx: rec.rob_idx,
                            rob_gen: rec.rob_gen,
                            alloc_no: rec.alloc_no,
                            dispatch_slot: vidx,
                            sre_id: rec.sre_id,
                            mem_size: rec.mem_size,
                            is_lr: rec.is_lr,
                            is_atomic: rec.is_atomic,
                            dest_phys_reg: dest_phys,
                            dest_valid,
                            is_signed: rec.is_signed,
                            is_acquire: rec.is_acquire,
                            strictly_ordered: rec.is_sc,
                            sq_idx: load_sq_idx,
                            force_virt: rec.force_virt,
                            load_execute: rec.load_execute,
                            vec_uop: {
                                let mut vu = rec.vec_uop;
                                vu.dest_vec_reg = dest_phys;
                                vu
                            },
                            sib_total: rec.vec_uop_count,
                            cluster_id: cid,
                            iq_local_id: 0,
                        });
                        iq_req.lq_idx = Some(lidx);
                    }

                    batch_tids[batch_count] = cur_tid;
                    batch_clusters[batch_count] = cid;
                    batch_reqs[batch_count] = iq_req;
                    batch_count = batch_count.wrapping_add(1);
                    pops[cur_tid] = pops[cur_tid].wrapping_add(1);
                    dispatched_count = dispatched_count.wrapping_add(1);
                    vidx += 1;
                }
            }
            offset += 1;
        }

        // 5. Phase B: per-cluster batched iq_dispatch + ADR-0033 producer/dependency wiring.
        if batch_count > 0 {
            // Pre-pass: refresh insert_ready_bits from Scoreboard for sources not produced
            // by an earlier instruction in this same batch (prevents deadlock if producer
            // completed between Rename and Dispatch).
            let mut pre_flat = [0usize; MAX_WIDTH * MAX_DEST_REGS];
            let mut pre_len = 0usize;
            let mut pbi = 0;
            while pbi < batch_count {
                let mut s_idx = 0;
                while s_idx < batch_reqs[pbi].num_src_regs && s_idx < MAX_SRC_REGS {
                    let sf = batch_reqs[pbi].phys_src_reg[s_idx].flat_index;
                    let mut in_batch = false;
                    if sf != 0 {
                        let mut pk = 0;
                        while pk < pre_len {
                            if pre_flat[pk] == sf {
                                in_batch = true;
                                break;
                            }
                            pk += 1;
                        }
                    }
                    if in_batch {
                        // C14a (Dispatch §2): older producer in this batch overrides stale readiness.
                        batch_reqs[pbi].ready_src_idx[s_idx] = false;
                        batch_reqs[pbi].insert_ready_bits[s_idx] = false;
                    } else if !batch_reqs[pbi].ready_src_idx[s_idx] {
                        let (ready, _, _) = self.sb_get_producer.call(sf);
                        if ready {
                            batch_reqs[pbi].insert_ready_bits[s_idx] = true;
                        }
                    }
                    s_idx += 1;
                }
                let mut d_idx = 0;
                while d_idx < batch_reqs[pbi].num_dest_regs && d_idx < MAX_DEST_REGS {
                    let df = batch_reqs[pbi].phys_dest_reg[d_idx].flat_index;
                    if df != 0 && pre_len < MAX_WIDTH * MAX_DEST_REGS {
                        pre_flat[pre_len] = df;
                        pre_len = pre_len.wrapping_add(1);
                    }
                    d_idx += 1;
                }
                pbi += 1;
            }

            let mut local_indices: [Option<usize>; W] = [None; W];
            let mut sec_indices: [Option<usize>; W] = [None; W];

            // Dispatch one batch per non-empty cluster (deterministic cluster order 0..5).
            let mut cid = 0;
            while cid < NUM_CLUSTERS {
                let mut cbatch = IQ_DISPATCH_BATCH_REQ_EMPTY;
                let mut orig_map = [0usize; MAX_WIDTH];
                let mut bi = 0;
                while bi < batch_count {
                    if batch_clusters[bi] == cid {
                        cbatch.reqs[cbatch.count] = batch_reqs[bi];
                        orig_map[cbatch.count] = bi;
                        cbatch.count = cbatch.count.wrapping_add(1);
                    }
                    bi += 1;
                }
                if cbatch.count > 0 {
                    let cresp = self.iq_dispatch[cid].call(cbatch);
                    let mut ri = 0;
                    while ri < cresp.count && ri < cbatch.count {
                        local_indices[orig_map[ri]] = Some(cresp.indices[ri]);
                        sec_indices[orig_map[ri]] = cresp.secondary_indices[ri];
                        ri += 1;
                    }
                }
                cid += 1;
            }

            // Intra-batch shadow: small CAM of (dest_flat, producer_gid, producer_tag, producer_seqnum) written this cycle.
            let mut sh_flat = [0usize; MAX_WIDTH * MAX_DEST_REGS];
            let mut sh_gid = [0usize; MAX_WIDTH * MAX_DEST_REGS];
            let mut sh_tag = [crate::cl::types::ROB_TAG_NONE; MAX_WIDTH * MAX_DEST_REGS];
            let mut sh_seq = [ProbeVal::new(0u64); MAX_WIDTH * MAX_DEST_REGS];
            let mut sh_len = 0usize;

            let mut bi = 0;
            while bi < batch_count {
                let cur_tid = batch_tids[bi];
                let cid = batch_clusters[bi];
                let req = batch_reqs[bi];
                if let Some(lidx) = local_indices[bi] {
                    let base = pure::cluster_base(cid);
                    let my_gid = base.wrapping_add(lidx);
                    let std_gid_opt = match sec_indices[bi] {
                        Some(s_lidx) => Some(base.wrapping_add(s_lidx)),
                        None => None,
                    };

                    // Resolve not-ready sources: intra-batch shadow first (latest wins),
                    // then sb_get_producer. For split stores (ADR 0027), s_idx==1 routes
                    // to the STD secondary slot (and also primary for AMO/SC).
                    let mut s_idx = 0;
                    while s_idx < req.num_src_regs && s_idx < MAX_SRC_REGS {
                        if !req.ready_src_idx[s_idx] && !req.insert_ready_bits[s_idx] {
                            let src_flat = req.phys_src_reg[s_idx].flat_index;
                            let mut shadow_hit: Option<(usize, u16, ProbeVal<u64>)> = None;
                            let mut sk = sh_len;
                            while sk > 0 {
                                sk -= 1;
                                if sh_flat[sk] == src_flat {
                                    shadow_hit = Some((sh_gid[sk], sh_tag[sk], sh_seq[sk]));
                                    break;
                                }
                            }
                            let dep_prod: Option<(usize, u16, ProbeVal<u64>)> = if let Some((pgid, ptag, pseq)) = shadow_hit {
                                Some((pgid, ptag, pseq))
                            } else {
                                let (ready, pgid, ptag) = self.sb_get_producer.call(src_flat);
                                if !ready {
                                    Some((pgid, ptag, ProbeVal::new(0)))
                                } else {
                                    None
                                }
                            };
                            if let Some((pgid, ptag, pseq)) = dep_prod {
                                if s_idx == 1 {
                                    if let Some(sgid) = std_gid_opt {
                                        self.iq_set_dependency.call(IQDepReq {
                                            producer_gid: pgid,
                                            consumer_gid: sgid,
                                            src_idx: s_idx,
                                            producer_seqnum: pseq,
                                            producer_tag: ptag,
                                        });
                                        if req.is_load || req.is_sc {
                                            self.iq_set_dependency.call(IQDepReq {
                                                producer_gid: pgid,
                                                consumer_gid: my_gid,
                                                src_idx: s_idx,
                                                producer_seqnum: pseq,
                                                producer_tag: ptag,
                                            });
                                        }
                                    } else {
                                        self.iq_set_dependency.call(IQDepReq {
                                            producer_gid: pgid,
                                            consumer_gid: my_gid,
                                            src_idx: s_idx,
                                            producer_seqnum: pseq,
                                            producer_tag: ptag,
                                        });
                                    }
                                } else {
                                    self.iq_set_dependency.call(IQDepReq {
                                        producer_gid: pgid,
                                        consumer_gid: my_gid,
                                        src_idx: s_idx,
                                        producer_seqnum: pseq,
                                        producer_tag: ptag,
                                    });
                                }
                            }
                        }
                        s_idx += 1;
                    }

                    // Implicit vector dependencies: v0 mask (phys_mask_reg) and old_vd (phys_old_dest_reg).
                    let is_vec_lsu_d = req.inst.category == crate::cl::types::InstCategory::VecLsuUnitStrideLoad
                        || req.inst.category == crate::cl::types::InstCategory::VecLsuUnitStrideStore;
                    if cid == crate::cl::params::CLUSTER_VECTOR || is_vec_lsu_d {
                        let extra_flats: [usize; 2] = [
                            if req.inst.phys_mask_reg.reg_class == crate::cl::types::REG_CLASS_VEC {
                                req.inst.phys_mask_reg.flat_index
                            } else {
                                0
                            },
                            if (req.inst.category == crate::cl::types::InstCategory::VecAluVv
                                || req.inst.category == crate::cl::types::InstCategory::VecLsuUnitStrideLoad)
                                && req.inst.phys_old_dest_reg.reg_class == crate::cl::types::REG_CLASS_VEC
                            {
                                req.inst.phys_old_dest_reg.flat_index
                            } else {
                                0
                            },
                        ];
                        let mut ei = 0;
                        while ei < 2 {
                            let ef = extra_flats[ei];
                            if ef != 0 {
                                let mut dup = false;
                                let mut ck = 0;
                                while ck < req.num_src_regs && ck < MAX_SRC_REGS {
                                    if req.phys_src_reg[ck].flat_index == ef {
                                        dup = true;
                                        break;
                                    }
                                    ck += 1;
                                }
                                if ei == 1 && ef == extra_flats[0] {
                                    dup = true;
                                }
                                if !dup {
                                    let mut shadow_hit: Option<(usize, u16, ProbeVal<u64>)> = None;
                                    let mut sk = sh_len;
                                    while sk > 0 {
                                        sk -= 1;
                                        if sh_flat[sk] == ef {
                                            shadow_hit = Some((sh_gid[sk], sh_tag[sk], sh_seq[sk]));
                                            break;
                                        }
                                    }
                                    let dep_prod: Option<(usize, u16, ProbeVal<u64>)> =
                                        if let Some((pgid, ptag, pseq)) = shadow_hit {
                                            Some((pgid, ptag, pseq))
                                        } else {
                                            let (ready, pgid, ptag) = self.sb_get_producer.call(ef);
                                            if !ready {
                                                Some((pgid, ptag, ProbeVal::new(0)))
                                            } else {
                                                None
                                            }
                                        };
                                    if let Some((pgid, ptag, pseq)) = dep_prod {
                                        self.iq_set_dependency.call(IQDepReq {
                                            producer_gid: pgid,
                                            consumer_gid: my_gid,
                                            src_idx: MAX_SRC_REGS - 1,
                                            producer_seqnum: pseq,
                                            producer_tag: ptag,
                                        });
                                    }
                                }
                            }
                            ei += 1;
                        }
                    }

                    // Register dest regs on Scoreboard + intra-batch shadow.
                    let my_tag = crate::cl::types::pure::rob_tag_pack(req.inst.rob_gen, req.inst.rob_idx);
                    let mut d_idx = 0;
                    while d_idx < req.num_dest_regs && d_idx < MAX_DEST_REGS {
                        let dest_flat = req.phys_dest_reg[d_idx].flat_index;
                        self.sb_set_producer.call((dest_flat, my_gid, my_tag));
                        if sh_len < MAX_WIDTH * MAX_DEST_REGS {
                            sh_flat[sh_len] = dest_flat;
                            sh_gid[sh_len] = my_gid;
                            sh_tag[sh_len] = my_tag;
                            sh_seq[sh_len] = req.inst.seqnum;
                            sh_len = sh_len.wrapping_add(1);
                        }
                        d_idx += 1;
                    }
                } else {
                    // Safety net: un-pop so instruction retries next cycle.
                    pops[cur_tid] = pops[cur_tid].saturating_sub(1);
                    fsm_next[cur_tid] = Some(FSM_BLOCKED);
                }
                bi += 1;
            }
        }

        let next_rr_tid = start_tid.wrapping_add(1) % NT;
        self.next_step.set(DispatchStepDelta {
            pushed_count,
            pushed_insts,
            pushed_tids,
            drain_all,
            drain_seqnum,
            drain_pos,
            pops,
            fsm_next,
            next_rr_tid,
        });
    }

    /// W4 backward-bus contribution: `iew_block` / `iew_unblock`.
    #[once]
    pub fn up_bc_contribute(&mut self) {
        let mut block = [false; NT];
        let mut unblock = [false; NT];
        let mut free_disp = [0u8; NT];
        let mut tid = 0;
        while tid < NT {
            let free = if self.state_fifo_len[tid] < FIFO_CAP { FIFO_CAP - self.state_fifo_len[tid] } else { 0 };
            free_disp[tid] = if free > 255 { 255 } else { free as u8 };
            let fifo_full = free == 0;
            block[tid] = fifo_full;
            unblock[tid] = self.state_was_blocked[tid] && !fifo_full;
            tid += 1;
        }
        self.bc_contribution.call(DispatchBackwardContrib {
            iew_block: block,
            iew_unblock: unblock,
            free_disp_entries: free_disp,
        });
    }

    #[commit]
    pub fn commit(&mut self) {
        // 0. Snapshot state_was_blocked BEFORE push/pop (W4).
        let mut t0 = 0;
        while t0 < NT {
            self.state_was_blocked[t0] = self.state_fifo_len[t0] >= FIFO_CAP;
            t0 += 1;
        }

        if let Some(d) = self.next_step.try_consume() {
            // 1. Append pushed rename entries to per-thread FIFOs.
            let mut pi = 0;
            while pi < d.pushed_count {
                let tid = d.pushed_tids[pi];
                let len = self.state_fifo_len[tid];
                assert!(len < FIFO_CAP, "DispatchCL FIFO overflow (tid={tid}, len={len}, cap={FIFO_CAP})");
                self.state_fifos[tid][len] = d.pushed_insts[pi];
                self.state_fifo_len[tid] = len.wrapping_add(1);
                pi += 1;
            }

            // 2. Apply P7-D4 drain, pops, and FSM updates per thread.
            let mut tid = 0;
            while tid < NT {
                if d.drain_all[tid] {
                    let mut kept = [RENAME_INST_RECORD_EMPTY; FIFO_CAP];
                    let mut klen = 0usize;
                    let mut ei = 0;
                    while ei < self.state_fifo_len[tid] {
                        let e = self.state_fifos[tid][ei];
                        if e.alloc_no <= d.drain_pos[tid] {
                            kept[klen] = e;
                            klen = klen.wrapping_add(1);
                        }
                        ei += 1;
                    }
                    self.state_fifos[tid] = kept;
                    self.state_fifo_len[tid] = klen;
                    self.state_squash_boundary[tid] = d.drain_seqnum[tid];
                }

                let pop_n = d.pops[tid];
                if pop_n > 0 {
                    let cur_len = self.state_fifo_len[tid];
                    if pop_n >= cur_len {
                        self.state_fifo_len[tid] = 0;
                    } else {
                        let new_len = cur_len.wrapping_sub(pop_n);
                        let mut k = 0;
                        while k < new_len {
                            self.state_fifos[tid][k] = self.state_fifos[tid][k.wrapping_add(pop_n)];
                            k += 1;
                        }
                        self.state_fifo_len[tid] = new_len;
                    }
                }

                if let Some(nf) = d.fsm_next[tid] {
                    self.state_fsm[tid] = nf;
                }
                tid += 1;
            }

            self.state_rr_tid = d.next_rr_tid;
        }
    }
}

// ---- Phase 2I: Dispatch 16-Position Registered FIFO with Partial Credits (Dispatch §§1–2) ----
// Advertises `min(free, RENAME_WIDTH)` credits (blocking agrees with 0 credits),
// accepts partial bundles (arriving records become eligible next cycle even when empty),
// rejects same-cycle returned space, retains blocked suffix under cluster limits
// (distinct FP/VEC pressure), and squashes younger queued/arriving records before writes.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ratchet::ClTrace)]
pub struct DispatchFifoEntry {
    pub valid: bool,
    pub cluster: usize,
    pub is_scalar_store: bool,
    pub rob_tag: u16,
}

pub const DISPATCH_FIFO_ENTRY_EMPTY: DispatchFifoEntry = DispatchFifoEntry {
    valid: false,
    cluster: 0,
    is_scalar_store: false,
    rob_tag: crate::cl::types::ROB_TAG_NONE,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ratchet::ClTrace)]
pub struct DispatchFifoEnqReq {
    pub count: usize,
    pub entries: [DispatchFifoEntry; MAX_WIDTH],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ratchet::ClTrace)]
pub struct DispatchDeqLimits {
    pub free_slots: [usize; crate::cl::params::NUM_CLUSTERS],
}

#[cl_component]
pub struct DispatchWideFifoCL<
    const DEPTH: usize = 16,
    const WIDTH: usize = MAX_WIDTH,
> {
    #[state(default = [DISPATCH_FIFO_ENTRY_EMPTY; DEPTH])]
    pub fifo: [DispatchFifoEntry; DEPTH],
    #[state(default = 0)]
    pub head: usize,
    #[state(default = 0)]
    pub count: usize,
    /// Credits freed by dequeue this cycle become visible NEXT cycle (no same-cycle reuse).
    #[state(default = DEPTH)]
    pub advertised_free: usize,
    #[state(default = 0)]
    pub last_dispatched_count: usize,

    #[probe(state, layer = "perf", default = 0)]
    pub perf_dispatched: ratchet::ProbeState<u64>,
    #[probe(state, layer = "perf", default = 0)]
    pub perf_squashed_entries: ratchet::ProbeState<u64>,

    #[pending(vis = bypass)]
    pending_enq: ratchet::Pending<DispatchFifoEnqReq>,
    #[pending(vis = bypass)]
    pending_deq: ratchet::Pending<DispatchDeqLimits>,
    #[pending(vis = bypass)]
    pending_squash_keep: ratchet::Pending<usize>,
}

impl<const DEPTH: usize, const WIDTH: usize> DispatchWideFifoCL<DEPTH, WIDTH> {
    pub fn construct() -> Self {
        assert!(DEPTH >= WIDTH && WIDTH >= 1);
        Self::cl_new()
    }
}

#[cl_impl]
impl<const DEPTH: usize, const WIDTH: usize> DispatchWideFifoCL<DEPTH, WIDTH> {
    /// Advertised credits to Rename: `min(advertised_free, WIDTH)` (0..=8) + block bit.
    #[callee]
    pub fn credit_bundle(&self) -> crate::cl::types::DispatchCreditBundle {
        let c = if self.advertised_free < WIDTH {
            self.advertised_free
        } else {
            WIDTH
        };
        crate::cl::types::DispatchCreditBundle {
            tid: 0,
            credits: c as u8,
            blocked: c == 0,
        }
    }

    /// Enqueue a partial or full bundle from Rename (rejects if count > advertised_free).
    #[callee(vis = bypass)]
    pub fn enqueue(&mut self, req: DispatchFifoEnqReq) -> bool {
        if req.count > self.advertised_free || req.count > WIDTH {
            return false;
        }
        if req.count > 0 {
            self.pending_enq.set(req);
        }
        true
    }

    /// Attempt ordered issue-queue insertion from the registered FIFO head.
    #[callee(vis = bypass)]
    pub fn step_dispatch(&mut self, lim: DispatchDeqLimits) {
        self.pending_deq.set(lim);
    }

    /// Squash younger queued and arriving records before IQ writes (keeps `keep_count` oldest).
    #[callee(vis = bypass)]
    pub fn squash_keep(&mut self, keep_count: usize) {
        self.pending_squash_keep.set(keep_count);
    }

    #[commit]
    pub fn apply(&mut self) {
        self.last_dispatched_count = 0;

        // 1. Squash removes younger queued AND arriving records before IQ allocation (Dispatch §1).
        let sq = self.pending_squash_keep.try_consume();
        if let Some(keep) = sq {
            let k = if keep < self.count { keep } else { self.count };
            let dropped = self.count.wrapping_sub(k);
            let mut d = 0usize;
            while d < dropped {
                let pos = (self.head.wrapping_add(k).wrapping_add(d)) % DEPTH;
                self.fifo[pos] = DISPATCH_FIFO_ENTRY_EMPTY;
                d = d.wrapping_add(1);
            }
            self.count = k;
            let _ = self.pending_enq.try_consume();
            let _ = self.pending_deq.try_consume();
            self.advertised_free = DEPTH - self.count;
            ratchet::probe!(self.perf_squashed_entries += dropped as u64);
            return;
        }

        // 2. Ordered IQ insertion from EXISTING registered entries only (arriving records wait 1 cycle!).
        let mut deq_n = 0usize;
        if let Some(lim) = self.pending_deq.try_consume() {
            let limits = [
                crate::cl::params::INT_INSERT_WIDTH,
                crate::cl::params::FP_INSERT_WIDTH,
                crate::cl::params::BRANCH_INSERT_WIDTH,
                crate::cl::params::VECTOR_INSERT_WIDTH,
                crate::cl::params::MEM_INSERT_WIDTH,
            ];
            let mut used = [0usize; crate::cl::params::NUM_CLUSTERS];
            let max_d = if self.count < WIDTH { self.count } else { WIDTH };
            while deq_n < max_d {
                let pos = (self.head.wrapping_add(deq_n)) % DEPTH;
                let e = self.fifo[pos];
                if !e.valid || e.cluster >= crate::cl::params::NUM_CLUSTERS {
                    break;
                }
                let need = if e.cluster == crate::cl::params::CLUSTER_MEM && e.is_scalar_store {
                    2usize
                } else {
                    1usize
                };
                let rem_free = lim.free_slots[e.cluster].saturating_sub(used[e.cluster]);
                let rem_cap = limits[e.cluster].saturating_sub(used[e.cluster]);
                if rem_free < need || rem_cap < need {
                    break;
                }
                used[e.cluster] = used[e.cluster].wrapping_add(need);
                self.fifo[pos] = DISPATCH_FIFO_ENTRY_EMPTY;
                deq_n = deq_n.wrapping_add(1);
            }
            self.head = (self.head.wrapping_add(deq_n)) % DEPTH;
            self.count = self.count.wrapping_sub(deq_n);
            self.last_dispatched_count = deq_n;
            ratchet::probe!(self.perf_dispatched += deq_n as u64);
        }

        // 3. Enqueue arriving records (never using same-cycle dequeue credits).
        if let Some(enq) = self.pending_enq.try_consume() {
            let mut i = 0usize;
            while i < enq.count && self.count < DEPTH {
                let pos = (self.head.wrapping_add(self.count)) % DEPTH;
                self.fifo[pos] = enq.entries[i];
                self.count = self.count.wrapping_add(1);
                i = i.wrapping_add(1);
            }
        }

        // 4. Refresh registered credit advertisement for next cycle.
        self.advertised_free = DEPTH - self.count;
    }
}
