//! RenameMapCL: speculative, architectural, and checkpointed rename map table,
//! converted from `rename_map_cl.py` (`RenameMap_Block_Spec.md` §§1–8).
//!
//! Architecture & invariants:
//! - Three logical map views: `state_spec_map`, `state_arch_map`, and
//!   `state_ckpt_map` (`NUM_CKPT` slots, boot-seeded at slot 0 with distinct
//!   `state_ckpt_boot[0] = true`, `robidx = -1`).
//! - Passive storage component (no `#[once]` actions); wires to `FreeList`
//!   via `#[caller]` ports `free_list_alloc` and `free_list_clear_alloc`.
//! - `rename_bundle`: combined source lookup + dest rename in instruction
//!   order with source-before-dest and intra-bundle bypass; Misc class
//!   (`REG_CLASS_MISC`) uses identity mapping without FreeList allocation.
//! - `commit_set_req`: bulk one-call-per-cycle protocol with intra-call
//!   forwarding returning `old_phys_reg` for each entry; `is_commit = true`
//!   updates `arch_map` only (and patches stale `ckpt_map` entries before
//!   any same-cycle restore).
//! - `checkpoint_restore`: P8/P6 wrap-proof extended-distance CAM keyed on
//!   `(rob_idx, gen)` with ADR-0010 full-ring `0 -> M` remap and distinct
//!   boot-tag sentinel rank `4 * M`; asserts CAM hit.
//! - `arch_map_restore`: trap squash recovery copying `arch_map[tid]` ->
//!   `spec_map[tid]`, invalidating checkpoints for `tid`, and re-seeding
//!   boot slot 0.

use crate::cl::params::{
    ALLOC_WIDTH, MAX_CHECKPOINTS, MAX_DEST_REGS, MAX_SRC_REGS, MAX_THREADS, MAX_WIDTH,
    NUM_RENAMEABLE_CLASSES, ROB_SIZE,
};
use crate::cl::types::{
    CommitRenameMapReq, CommitRenameMapResp, PhysRegId, RenameFreeListResp,
    RenameMapArchRestoreReq, RenameMapCheckpointRestoreReq, RenameMapCheckpointRestoreResp,
    RenameMapCheckpointSaveReq, RenameMapLookupReq, RenameMapLookupResp, RenameMapRenameReq,
    RenameMapRenameResp, RenameMapSetReq, RenameMapSetResp, COMMIT_RMAP_RESP_EMPTY, PHYS_REG_ZERO,
    REG_CLASS_FFLAGS, REG_CLASS_MISC, RMAP_COMMIT_WIDTH, RMAP_LOOKUP_RESP_EMPTY,
    RMAP_LOOKUP_WIDTH, RMAP_RENAME_RESP_EMPTY, RMAP_RENAME_WIDTH, RMAP_SET_RESP_EMPTY,
    RMAP_SET_WIDTH,
};
use ratchet::{cl_component, cl_impl, probe, ClTrace, Pending, ProbeState, ProbeVal};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct BypassApplyOp {
    tid: usize,
    valid: [bool; RMAP_RENAME_WIDTH],
    reg_class: [usize; RMAP_RENAME_WIDTH],
    arch_idx: [usize; RMAP_RENAME_WIDTH],
    phys_reg: [PhysRegId; RMAP_RENAME_WIDTH],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct SetApplyOp {
    tid: usize,
    valid: [bool; RMAP_SET_WIDTH],
    reg_class: [usize; RMAP_SET_WIDTH],
    arch_idx: [usize; RMAP_SET_WIDTH],
    phys_reg: [PhysRegId; RMAP_SET_WIDTH],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct CommitApplyOp {
    tid: usize,
    count: usize,
    valid: [bool; RMAP_COMMIT_WIDTH],
    reg_class: [usize; RMAP_COMMIT_WIDTH],
    arch_idx: [usize; RMAP_COMMIT_WIDTH],
    is_commit: [bool; RMAP_COMMIT_WIDTH],
    phys_reg: [PhysRegId; RMAP_COMMIT_WIDTH],
    freed_ckpt_mask: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct CkptRestoreOp {
    found_slot: usize,
    tid: usize,
    alloc_ptr: i32,
    gen: u8,
    restored_ext: i64,
}

#[ratchet::cl_pure]
pub mod pure {
    use crate::cl::params::{ALLOC_WIDTH, NUM_RENAMEABLE_CLASSES};
    use crate::cl::types::{RenameFreeListReq, RenameMapRenameReq, RMAP_RENAME_WIDTH};

    /// Build the `RenameFreeListReq` corresponding to all valid renameable dests.
    pub fn build_fl_alloc_req(rename_req: &RenameMapRenameReq) -> RenameFreeListReq<ALLOC_WIDTH> {
        let mut fl_req = RenameFreeListReq {
            valid: [false; ALLOC_WIDTH],
            reg_class: [0; ALLOC_WIDTH],
        };
        let mut ri = 0;
        while ri < RMAP_RENAME_WIDTH {
            if rename_req.valid[ri] {
                let c = rename_req.arch_reg[ri].reg_class;
                if c < NUM_RENAMEABLE_CLASSES {
                    fl_req.valid[ri] = true;
                    fl_req.reg_class[ri] = c;
                }
            }
            ri += 1;
        }
        fl_req
    }

    /// P8/P6 wrap-proof boundary rank: `ext_b = (A - instr) mod M + prev`
    /// with ADR-0010 full-ring `0 -> M` remap.
    pub fn p8_boundary_ext(
        alloc_ptr: i32,
        instr_rob_idx: i32,
        boundary_prev: bool,
        boot_squash: bool,
        live_entries: usize,
        rob_m: usize,
    ) -> i64 {
        let m = rob_m as i64;
        if boot_squash || instr_rob_idx < 0 {
            return m.wrapping_mul(4);
        }
        let diff = (alloc_ptr as i64).wrapping_sub(instr_rob_idx as i64);
        let mut ext = ((diff % m).wrapping_add(m)) % m;
        if ext == 0 && live_entries == rob_m {
            ext = m;
        }
        if boundary_prev {
            ext = ext.wrapping_add(1);
        }
        ext
    }

    /// P8 checkpoint tag extended distance: `signed_gen_delta * M + (A - rob_idx)`.
    /// With retire-time slot freeing, every live non-boot checkpoint is at most
    /// 1 generation older than `cur_gen` (`d in {0, 1}`), while a same-cycle
    /// wrong-path save across the wrap boundary has `d == 3` (`-1` generation).
    pub fn p8_ckpt_ext(
        alloc_ptr: i32,
        cur_gen: u8,
        ckpt_rob_idx: i32,
        ckpt_gen: u8,
        ckpt_boot: bool,
        rob_m: usize,
    ) -> i64 {
        let m = rob_m as i64;
        if ckpt_boot {
            return m.wrapping_mul(4);
        }
        let d = cur_gen.wrapping_sub(ckpt_gen) & 0x3;
        let gen_delta: i64 = if d == 3 { -1 } else { d as i64 };
        let diff = (alloc_ptr as i64).wrapping_sub(ckpt_rob_idx as i64);
        gen_delta.wrapping_mul(m).wrapping_add(diff)
    }

    /// Initial free-slot mask after boot/trap reset (slot 0 reserved for boot
    /// snapshot whenever `num_ckpt > 1`).
    pub fn init_free_mask(num_ckpt: usize) -> u64 {
        if num_ckpt == 0 {
            0
        } else if num_ckpt == 1 {
            1
        } else {
            let full = if num_ckpt >= 64 {
                u64::MAX
            } else {
                1u64.wrapping_shl(num_ckpt as u32).wrapping_sub(1)
            };
            full & !1u64
        }
    }
}

#[cl_component]
pub struct RenameMapCL<
    const NT: usize = MAX_THREADS,
    const NUM_CKPT: usize = MAX_CHECKPOINTS,
    const MAX_ARCH: usize = 32,
    const ROB_M: usize = ROB_SIZE,
> {
    // Speculative, architectural, and checkpointed rename maps.
    #[state(default = [[[PHYS_REG_ZERO; MAX_ARCH]; NUM_RENAMEABLE_CLASSES]; NT])]
    pub state_spec_map: [[[PhysRegId; MAX_ARCH]; NUM_RENAMEABLE_CLASSES]; NT],
    #[state(default = [[[PHYS_REG_ZERO; MAX_ARCH]; NUM_RENAMEABLE_CLASSES]; NT])]
    pub state_arch_map: [[[PhysRegId; MAX_ARCH]; NUM_RENAMEABLE_CLASSES]; NT],
    #[state(default = [[[PHYS_REG_ZERO; MAX_ARCH]; NUM_RENAMEABLE_CLASSES]; NUM_CKPT])]
    pub state_ckpt_map: [[[PhysRegId; MAX_ARCH]; NUM_RENAMEABLE_CLASSES]; NUM_CKPT],
    #[state(default = [[[0; MAX_ARCH]; NUM_RENAMEABLE_CLASSES]; NT])]
    pub state_pin_count: [[[u16; MAX_ARCH]; NUM_RENAMEABLE_CLASSES]; NT],

    // Checkpoint tag & status metadata (P8 / P6).
    #[state(default = [ProbeVal::new(0); NUM_CKPT])]
    pub state_ckpt_seqnum: [ProbeVal<u64>; NUM_CKPT],
    #[state(default = [0; NUM_CKPT])]
    pub state_ckpt_tid: [usize; NUM_CKPT],
    #[state(default = [false; NUM_CKPT])]
    pub state_ckpt_valid: [bool; NUM_CKPT],
    #[state(default = [0; NUM_CKPT])]
    pub state_ckpt_robidx: [i32; NUM_CKPT],
    #[state(default = [0; NUM_CKPT])]
    pub state_ckpt_gen: [u8; NUM_CKPT],
    #[state(default = [false; NUM_CKPT])]
    pub state_ckpt_boot: [bool; NUM_CKPT],
    /// Registered free-slot bitmask (bit s = 1 iff slot s is free & non-boot).
    #[state(default = 0)]
    pub state_ckpt_free_mask: u64,
    #[state(default = 0)]
    pub state_ckpt_next_free: usize,
    #[state(default = false)]
    pub state_ckpt_overflow: bool,
    #[probe(state, layer = "debug", default = false)]
    pub state_restore_done: ProbeState<bool>,
    #[probe(state, layer = "debug", default = false)]
    pub state_save_done: ProbeState<bool>,
    #[probe(state, layer = "debug", default = 0)]
    pub state_save_id: ProbeState<usize>,
    #[state(default = true)]
    boot: bool,

    // Pending buffers (written by callees, consumed in #[commit]).
    #[pending]
    pending_bypass: Pending<BypassApplyOp>,
    #[pending]
    pending_clear_bypass: Pending<()>,
    #[pending]
    pending_set: Pending<SetApplyOp>,
    #[pending]
    pending_commit: Pending<CommitApplyOp>,
    #[pending]
    pending_ckpt_save: Pending<RenameMapCheckpointSaveReq>,
    #[pending]
    pending_ckpt_restore: Pending<CkptRestoreOp>,
    #[pending]
    pending_arch_restore: Pending<usize>,

    // Construct-time read-only configuration.
    pub num_phys_regs: [usize; NUM_RENAMEABLE_CLASSES],
    pub num_arch_regs: [usize; NUM_RENAMEABLE_CLASSES],
    pub misc_flat_offset: usize,
}

impl<const NT: usize, const NUM_CKPT: usize, const MAX_ARCH: usize, const ROB_M: usize>
    RenameMapCL<NT, NUM_CKPT, MAX_ARCH, ROB_M>
{
    pub fn construct(
        num_phys_regs: [usize; NUM_RENAMEABLE_CLASSES],
        num_arch_regs: [usize; NUM_RENAMEABLE_CLASSES],
    ) -> Self {
        assert!(NT >= 1 && NUM_CKPT >= 1 && MAX_ARCH >= 1 && ROB_M >= 1);
        let mut misc_off = 0usize;
        let mut c = 0;
        while c < NUM_RENAMEABLE_CLASSES {
            assert!(
                num_arch_regs[c] <= MAX_ARCH,
                "RenameMapCL: class {c} arch count {} exceeds MAX_ARCH={MAX_ARCH}",
                num_arch_regs[c]
            );
            misc_off += num_phys_regs[c];
            c += 1;
        }
        let mut s = Self::cl_new(num_phys_regs, num_arch_regs, misc_off);

        // Populate initial identity maps and seed boot checkpoint slot 0.
        let mut t = 0;
        while t < NT {
            let mut flat_off = 0usize;
            let mut cl = 0;
            while cl < NUM_RENAMEABLE_CLASSES {
                let mut a = 0;
                while a < num_arch_regs[cl] {
                    let pr = PhysRegId {
                        reg_class: cl,
                        index: a,
                        flat_index: flat_off + a,
                    };
                    s.state_spec_map[t][cl][a] = pr;
                    s.state_arch_map[t][cl][a] = pr;
                    if t == 0 {
                        s.state_ckpt_map[0][cl][a] = pr;
                    }
                    a += 1;
                }
                flat_off += num_phys_regs[cl];
                cl += 1;
            }
            t += 1;
        }
        s.state_ckpt_valid[0] = true;
        s.state_ckpt_tid[0] = 0;
        s.state_ckpt_seqnum[0] = ProbeVal::new(0);
        s.state_ckpt_robidx[0] = -1;
        s.state_ckpt_gen[0] = 0;
        s.state_ckpt_boot[0] = true;
        s.boot = false;
        s
    }
}

#[cl_impl]
impl<const NT: usize, const NUM_CKPT: usize, const MAX_ARCH: usize, const ROB_M: usize>
    RenameMapCL<NT, NUM_CKPT, MAX_ARCH, ROB_M>
{
    /// Combined lookup + rename for one rename bundle (Spec §§4.1–4.2).
    #[callee(rdy = !self.pending_bypass.valid())]
    pub fn rename_bundle(
        &mut self,
        lookup_req: RenameMapLookupReq,
        rename_req: RenameMapRenameReq,
        fl_resp: RenameFreeListResp<ALLOC_WIDTH>,
        tid: usize,
    ) -> (RenameMapLookupResp, RenameMapRenameResp) {
        let mut lookup_resp = RMAP_LOOKUP_RESP_EMPTY;
        let mut rename_resp = RMAP_RENAME_RESP_EMPTY;

        let mut bypass_valid = [false; RMAP_RENAME_WIDTH];
        let mut bypass_class = [0usize; RMAP_RENAME_WIDTH];
        let mut bypass_arch_idx = [0usize; RMAP_RENAME_WIDTH];
        let mut bypass_phys_reg = [PHYS_REG_ZERO; RMAP_RENAME_WIDTH];

        // 2. Process instructions in order: source-before-dest + intra-bundle bypass.
        let mut inst_idx = 0;
        while inst_idx < MAX_WIDTH {
            let src_base = inst_idx.wrapping_mul(MAX_SRC_REGS);
            let mut s_idx = 0;
            while s_idx < MAX_SRC_REGS {
                let slot = src_base.wrapping_add(s_idx);
                if slot < RMAP_LOOKUP_WIDTH && lookup_req.valid[slot] {
                    let ar = lookup_req.arch_reg[slot];
                    let c = ar.reg_class;
                    let a = ar.index;
                    if c == REG_CLASS_MISC {
                        lookup_resp.valid[slot] = true;
                        lookup_resp.phys_reg[slot] = PhysRegId {
                            reg_class: REG_CLASS_MISC,
                            index: a,
                            flat_index: self.misc_flat_offset.wrapping_add(a),
                        };
                    } else if c < NUM_RENAMEABLE_CLASSES && a < self.num_arch_regs[c] {
                        let mut phys = self.state_spec_map[tid][c][a];
                        let mut j = RMAP_RENAME_WIDTH;
                        while j > 0 {
                            j -= 1;
                            if bypass_valid[j] && bypass_class[j] == c && bypass_arch_idx[j] == a {
                                phys = bypass_phys_reg[j];
                                break;
                            }
                        }
                        lookup_resp.valid[slot] = true;
                        lookup_resp.phys_reg[slot] = phys;
                    }
                }
                s_idx += 1;
            }

            let dst_base = inst_idx.wrapping_mul(MAX_DEST_REGS);
            let mut d_idx = 0;
            while d_idx < MAX_DEST_REGS {
                let slot = dst_base.wrapping_add(d_idx);
                if slot < RMAP_RENAME_WIDTH && rename_req.valid[slot] {
                    let ar = rename_req.arch_reg[slot];
                    let c = ar.reg_class;
                    let a = ar.index;
                    if c == REG_CLASS_MISC {
                        let phys = PhysRegId {
                            reg_class: REG_CLASS_MISC,
                            index: a,
                            flat_index: self.misc_flat_offset.wrapping_add(a),
                        };
                        rename_resp.valid[slot] = true;
                        rename_resp.new_phys_reg[slot] = phys;
                        rename_resp.prev_phys_reg[slot] = phys;
                    } else if c < NUM_RENAMEABLE_CLASSES && a < self.num_arch_regs[c] {
                        let mut prev_phys = self.state_spec_map[tid][c][a];
                        let mut j = RMAP_RENAME_WIDTH;
                        while j > 0 {
                            j -= 1;
                            if bypass_valid[j] && bypass_class[j] == c && bypass_arch_idx[j] == a {
                                prev_phys = bypass_phys_reg[j];
                                break;
                            }
                        }
                        if self.state_pin_count[tid][c][a] > 0 {
                            rename_resp.valid[slot] = true;
                            rename_resp.new_phys_reg[slot] = prev_phys;
                            rename_resp.prev_phys_reg[slot] = prev_phys;
                            bypass_valid[slot] = true;
                            bypass_class[slot] = c;
                            bypass_arch_idx[slot] = a;
                            bypass_phys_reg[slot] = prev_phys;
                        } else if fl_resp.valid[slot] {
                            let new_phys = fl_resp.phys_reg[slot];
                            rename_resp.valid[slot] = true;
                            rename_resp.new_phys_reg[slot] = new_phys;
                            rename_resp.prev_phys_reg[slot] = prev_phys;
                            bypass_valid[slot] = true;
                            bypass_class[slot] = c;
                            bypass_arch_idx[slot] = a;
                            bypass_phys_reg[slot] = new_phys;
                        }
                    }
                }
                d_idx += 1;
            }
            inst_idx += 1;
        }

        self.pending_bypass.set(BypassApplyOp {
            tid,
            valid: bypass_valid,
            reg_class: bypass_class,
            arch_idx: bypass_arch_idx,
            phys_reg: bypass_phys_reg,
        });
        (lookup_resp, rename_resp)
    }

    /// Squash-recovery batch setEntry (updates `spec_map` only, Spec §4.3/§4.6).
    #[callee(rdy = !self.pending_set.valid())]
    pub fn set_req(&mut self, req: RenameMapSetReq, tid: usize) -> RenameMapSetResp {
        let mut resp = RMAP_SET_RESP_EMPTY;
        let mut valid = [false; RMAP_SET_WIDTH];
        let mut reg_class = [0usize; RMAP_SET_WIDTH];
        let mut arch_idx = [0usize; RMAP_SET_WIDTH];
        let mut phys_reg = [PHYS_REG_ZERO; RMAP_SET_WIDTH];
        let mut i = 0;
        while i < RMAP_SET_WIDTH {
            if req.valid[i] {
                let c = req.arch_reg[i].reg_class;
                let a = req.arch_reg[i].index;
                if c < NUM_RENAMEABLE_CLASSES && a < self.num_arch_regs[c] {
                    valid[i] = true;
                    reg_class[i] = c;
                    arch_idx[i] = a;
                    phys_reg[i] = req.phys_reg[i];
                    resp.done[i] = true;
                }
            }
            i += 1;
        }
        self.pending_set.set(SetApplyOp {
            tid,
            valid,
            reg_class,
            arch_idx,
            phys_reg,
        });
        resp
    }

    /// Bulk one-call-per-cycle commit setEntry with intra-call forwarding and
    /// retire-time checkpoint slot freeing.
    #[callee(rdy = !self.pending_commit.valid())]
    pub fn commit_set_req(&mut self, req: CommitRenameMapReq, tid: usize) -> CommitRenameMapResp {
        let mut resp = COMMIT_RMAP_RESP_EMPTY;
        if (!req.valid || req.count == 0) && req.freed_ckpt_mask == 0 {
            return resp;
        }
        let count = if !req.valid {
            0
        } else if req.count > RMAP_COMMIT_WIDTH {
            RMAP_COMMIT_WIDTH
        } else {
            req.count
        };
        let mut fwd_vals = [[PHYS_REG_ZERO; MAX_ARCH]; NUM_RENAMEABLE_CLASSES];
        let mut fwd_present = [[false; MAX_ARCH]; NUM_RENAMEABLE_CLASSES];

        let mut valid = [false; RMAP_COMMIT_WIDTH];
        let mut reg_class = [0usize; RMAP_COMMIT_WIDTH];
        let mut arch_idx = [0usize; RMAP_COMMIT_WIDTH];
        let mut is_commit = [false; RMAP_COMMIT_WIDTH];
        let mut phys_reg = [PHYS_REG_ZERO; RMAP_COMMIT_WIDTH];
        let mut processed = 0usize;

        let mut i = 0;
        while i < count {
            let c = req.arch_reg[i].reg_class;
            let a = req.arch_reg[i].index;
            if c < NUM_RENAMEABLE_CLASSES && a < self.num_arch_regs[c] {
                let old_pr = if fwd_present[c][a] {
                    fwd_vals[c][a]
                } else {
                    self.state_arch_map[tid][c][a]
                };
                resp.old_phys_reg[i] = old_pr;
                valid[processed] = true;
                reg_class[processed] = c;
                arch_idx[processed] = a;
                is_commit[processed] = req.is_commit[i];
                phys_reg[processed] = req.phys_reg[i];
                processed = processed.wrapping_add(1);
                if req.is_commit[i] {
                    fwd_vals[c][a] = req.phys_reg[i];
                    fwd_present[c][a] = true;
                }
            }
            i += 1;
        }
        if processed > 0 || req.freed_ckpt_mask != 0 {
            resp.ack = true;
            self.pending_commit.set(CommitApplyOp {
                tid,
                count: processed,
                valid,
                reg_class,
                arch_idx,
                is_commit,
                phys_reg,
                freed_ckpt_mask: req.freed_ckpt_mask,
            });
        }
        resp
    }

    /// D9: combinational read of committed fflags phys-reg flat index.
    #[callee]
    pub fn fflags_arch_read(&self, tid: usize) -> usize {
        self.state_arch_map[tid][REG_CLASS_FFLAGS][0].flat_index
    }

    /// Option-returning mapped-read adapter for `CSRFile::fflags_arch_read`.
    #[callee]
    pub fn fflags_arch_read_opt(&self, tid: usize) -> Option<usize> {
        if tid < NT {
            Some(self.state_arch_map[tid][REG_CLASS_FFLAGS][0].flat_index)
        } else {
            None
        }
    }

    #[callee(rdy = !self.pending_ckpt_save.valid())]
    pub fn checkpoint_save(&mut self, req: RenameMapCheckpointSaveReq) {
        if req.valid {
            self.pending_ckpt_save.set(req);
        }
    }

    /// Registered free-slot bitmask read (0 combinational depth).
    #[callee]
    pub fn ckpt_free_mask(&self) -> u64 {
        if self.boot {
            pure::init_free_mask(NUM_CKPT)
        } else {
            self.state_ckpt_free_mask
        }
    }

    /// P8/P6 wrap-proof extended-distance checkpoint restore CAM using bounded
    /// `(rob_idx, 2-bit gen)` tags.
    #[callee(rdy = !self.pending_ckpt_restore.valid())]
    pub fn checkpoint_restore(
        &mut self,
        req: RenameMapCheckpointRestoreReq,
    ) -> RenameMapCheckpointRestoreResp {
        let tid = req.tid;
        let cur_gen = req.gen & 0x3;
        let boot_squash = req.boot_squash || req.rob_idx < 0;
        let ext_b = pure::p8_boundary_ext(
            req.alloc_ptr,
            req.rob_idx,
            req.boundary_prev,
            boot_squash,
            req.live_entries,
            ROB_M,
        );

        let mut found_slot: Option<usize> = None;
        let mut best_ext: i64 = -1;
        let mut slot = 0;
        while slot < NUM_CKPT {
            if self.state_ckpt_valid[slot] && self.state_ckpt_tid[slot] == tid {
                if !boot_squash || self.state_ckpt_boot[slot] {
                    let ext_m = pure::p8_ckpt_ext(
                        req.alloc_ptr,
                        cur_gen,
                        self.state_ckpt_robidx[slot],
                        self.state_ckpt_gen[slot],
                        self.state_ckpt_boot[slot],
                        ROB_M,
                    );
                    if ext_m >= ext_b && (best_ext < 0 || ext_m < best_ext) {
                        best_ext = ext_m;
                        found_slot = Some(slot);
                    }
                }
            }
            slot += 1;
        }

        let sel = match found_slot {
            Some(s) => s,
            None => panic!(
                "P8/#80: RenameMapCL checkpoint CAM miss (tid={tid}, A={}, gen={cur_gen}, instr={}, extB={ext_b})",
                req.alloc_ptr, req.rob_idx
            ),
        };
        self.pending_ckpt_restore.set(CkptRestoreOp {
            found_slot: sel,
            tid,
            alloc_ptr: req.alloc_ptr,
            gen: cur_gen,
            restored_ext: best_ext,
        });
        RenameMapCheckpointRestoreResp {
            done: false,
            ckpt_id: sel,
            found: true,
            slot: Some(sel),
            seqnum: self.state_ckpt_seqnum[sel],
        }
    }

    #[callee(rdy = !self.pending_arch_restore.valid())]
    pub fn arch_map_restore(&mut self, req: RenameMapArchRestoreReq) {
        self.pending_arch_restore.set(req.tid);
    }

    #[callee(rdy = !self.pending_clear_bypass.valid())]
    pub fn clear_bypass(&mut self) {
        self.pending_clear_bypass.set(());
    }

    #[commit]
    pub fn commit(&mut self) {
        if self.boot {
            let mut t = 0;
            while t < NT {
                let mut flat_off = 0usize;
                let mut cl = 0;
                while cl < NUM_RENAMEABLE_CLASSES {
                    let mut a = 0;
                    while a < self.num_arch_regs[cl] {
                        let pr = PhysRegId {
                            reg_class: cl,
                            index: a,
                            flat_index: flat_off.wrapping_add(a),
                        };
                        self.state_spec_map[t][cl][a] = pr;
                        self.state_arch_map[t][cl][a] = pr;
                        if t == 0 {
                            self.state_ckpt_map[0][cl][a] = pr;
                        }
                        a += 1;
                    }
                    flat_off = flat_off.wrapping_add(self.num_phys_regs[cl]);
                    cl += 1;
                }
                t += 1;
            }
            let mut s = 0;
            while s < NUM_CKPT {
                self.state_ckpt_valid[s] = false;
                self.state_ckpt_boot[s] = false;
                s += 1;
            }
            self.state_ckpt_valid[0] = true;
            self.state_ckpt_tid[0] = 0;
            self.state_ckpt_seqnum[0] = ProbeVal::new(0);
            self.state_ckpt_robidx[0] = -1;
            self.state_ckpt_gen[0] = 0;
            self.state_ckpt_boot[0] = true;
            self.state_ckpt_next_free = 0;
            self.state_ckpt_free_mask = pure::init_free_mask(NUM_CKPT);
            self.state_ckpt_overflow = false;
            probe!(self.state_restore_done = false);
            probe!(self.state_save_done = false);
            self.boot = false;
        }

        // Step 0: Apply commit setEntry (`is_commit == true`) & retire-time checkpoint frees BEFORE restores.
        let commit_op = self.pending_commit.try_consume();
        if let Some(co) = commit_op {
            let mut ci = 0;
            while ci < co.count {
                if co.valid[ci] && co.is_commit[ci] {
                    let c = co.reg_class[ci];
                    let a = co.arch_idx[ci];
                    let new_pr = co.phys_reg[ci];
                    let old_flat = self.state_arch_map[co.tid][c][a].flat_index;
                    self.state_arch_map[co.tid][c][a] = new_pr;
                    let mut slot = 0;
                    while slot < NUM_CKPT {
                        if self.state_ckpt_valid[slot]
                            && self.state_ckpt_tid[slot] == co.tid
                            && self.state_ckpt_map[slot][c][a].flat_index == old_flat
                        {
                            self.state_ckpt_map[slot][c][a] = new_pr;
                        }
                        slot += 1;
                    }
                }
                ci += 1;
            }
            if co.freed_ckpt_mask != 0 {
                let mut fslot = 0;
                while fslot < NUM_CKPT && fslot < 64 {
                    if (co.freed_ckpt_mask & 1u64.wrapping_shl(fslot as u32)) != 0
                        && !self.state_ckpt_boot[fslot]
                    {
                        self.state_ckpt_valid[fslot] = false;
                    }
                    fslot += 1;
                }
            }
        }

        let arch_restore_op = self.pending_arch_restore.try_consume();
        let ckpt_restore_op = self.pending_ckpt_restore.try_consume();
        let mut clear_bypass = self.pending_clear_bypass.try_consume().is_some();
        let mut bypass_op = self.pending_bypass.try_consume();
        let mut set_op = self.pending_set.try_consume();
        let mut save_op = self.pending_ckpt_save.try_consume();

        // Step 1a: Trap arch_map_restore (highest priority).
        if let Some(restore_tid) = arch_restore_op {
            save_op = None;
            bypass_op = None;
            set_op = None;
            clear_bypass = false;

            let mut c = 0;
            while c < NUM_RENAMEABLE_CLASSES {
                let mut a = 0;
                while a < self.num_arch_regs[c] {
                    self.state_spec_map[restore_tid][c][a] = self.state_arch_map[restore_tid][c][a];
                    a += 1;
                }
                c += 1;
            }
            let mut m = 0;
            while m < NUM_CKPT {
                if self.state_ckpt_valid[m] && self.state_ckpt_tid[m] == restore_tid {
                    self.state_ckpt_valid[m] = false;
                }
                m += 1;
            }
            if restore_tid == 0 {
                self.state_ckpt_valid[0] = true;
                self.state_ckpt_tid[0] = 0;
                self.state_ckpt_seqnum[0] = ProbeVal::new(0);
                self.state_ckpt_robidx[0] = -1;
                self.state_ckpt_gen[0] = 0;
                self.state_ckpt_boot[0] = true;
                self.state_ckpt_next_free = 0;
                let mut cl = 0;
                while cl < NUM_RENAMEABLE_CLASSES {
                    let mut a = 0;
                    while a < self.num_arch_regs[cl] {
                        self.state_ckpt_map[0][cl][a] = self.state_arch_map[restore_tid][cl][a];
                        a += 1;
                    }
                    cl += 1;
                }
            }
            probe!(self.state_restore_done = true);
        } else if let Some(cr) = ckpt_restore_op {
            // Step 1b: Checkpoint restore (branch mispredict recovery).
            bypass_op = None;
            clear_bypass = false;

            let mut c = 0;
            while c < NUM_RENAMEABLE_CLASSES {
                let mut a = 0;
                while a < self.num_arch_regs[c] {
                    self.state_spec_map[cr.tid][c][a] = self.state_ckpt_map[cr.found_slot][c][a];
                    a += 1;
                }
                c += 1;
            }
            let mut m = 0;
            while m < NUM_CKPT {
                if self.state_ckpt_valid[m]
                    && self.state_ckpt_tid[m] == cr.tid
                    && !self.state_ckpt_boot[m]
                {
                    let ext_m = pure::p8_ckpt_ext(
                        cr.alloc_ptr,
                        cr.gen,
                        self.state_ckpt_robidx[m],
                        self.state_ckpt_gen[m],
                        self.state_ckpt_boot[m],
                        ROB_M,
                    );
                    if ext_m < cr.restored_ext {
                        self.state_ckpt_valid[m] = false;
                    }
                }
                m += 1;
            }
            probe!(self.state_restore_done = true);
        } else {
            probe!(self.state_restore_done = false);
        }

        // Step 2: clear_bypass discards pending_bypass.
        if clear_bypass {
            bypass_op = None;
        }

        // Step 3: Apply bypass to spec_map.
        if let Some(bo) = bypass_op {
            let mut i = 0;
            while i < RMAP_RENAME_WIDTH {
                if bo.valid[i] {
                    self.state_spec_map[bo.tid][bo.reg_class[i]][bo.arch_idx[i]] = bo.phys_reg[i];
                }
                i += 1;
            }
        }

        // Step 4: Apply squash-recovery setEntry to spec_map.
        if let Some(so) = set_op {
            let mut i = 0;
            while i < RMAP_SET_WIDTH {
                if so.valid[i] {
                    self.state_spec_map[so.tid][so.reg_class[i]][so.arch_idx[i]] = so.phys_reg[i];
                }
                i += 1;
            }
        }

        // Step 5: Apply deferred `is_commit == false` entries to spec_map.
        if let Some(co) = commit_op {
            let mut ci = 0;
            while ci < co.count {
                if co.valid[ci] && !co.is_commit[ci] {
                    self.state_spec_map[co.tid][co.reg_class[ci]][co.arch_idx[ci]] =
                        co.phys_reg[ci];
                }
                ci += 1;
            }
        }

        // Step 6: Apply checkpoint_save (captures post-update spec_map).
        if let Some(sv) = save_op {
            let sid = sv.ckpt_id;
            // Overflow means overwriting a still-live non-boot slot; the registered
            // free-mask guard in Rename prevents this by construction.
            self.state_ckpt_overflow = self.state_ckpt_valid[sid] && !self.state_ckpt_boot[sid];
            let mut c = 0;
            while c < NUM_RENAMEABLE_CLASSES {
                let mut a = 0;
                while a < self.num_arch_regs[c] {
                    self.state_ckpt_map[sid][c][a] = self.state_spec_map[sv.tid][c][a];
                    a += 1;
                }
                c += 1;
            }
            let mut m = 0;
            while m < NUM_CKPT {
                if m != sid
                    && self.state_ckpt_valid[m]
                    && self.state_ckpt_tid[m] == sv.tid
                    && !self.state_ckpt_boot[m]
                    && self.state_ckpt_robidx[m] == sv.rob_idx
                    && self.state_ckpt_gen[m] == (sv.gen & 0x3)
                {
                    panic!(
                        "DUPLICATE CHECKPOINT: slot {m} already has (tid={}, rob_idx={}, gen={}) when saving slot {sid}",
                        sv.tid,
                        sv.rob_idx,
                        sv.gen & 0x3
                    );
                }
                m += 1;
            }
            self.state_ckpt_seqnum[sid] = sv.seqnum;
            self.state_ckpt_tid[sid] = sv.tid;
            self.state_ckpt_valid[sid] = true;
            self.state_ckpt_robidx[sid] = sv.rob_idx;
            self.state_ckpt_gen[sid] = sv.gen & 0x3;
            self.state_ckpt_boot[sid] = false;
            probe!(self.state_save_done = true);
            probe!(self.state_save_id = sid);
            self.state_ckpt_next_free = self.state_ckpt_next_free.wrapping_add(1) % NUM_CKPT;
        } else {
            probe!(self.state_save_done = false);
            self.state_ckpt_overflow = false;
        }

        // Refresh registered free-slot bitmask for next cycle's 0-depth read.
        let mut fm = 0u64;
        let mut fs = 0;
        while fs < NUM_CKPT && fs < 64 {
            if !self.state_ckpt_valid[fs] && !self.state_ckpt_boot[fs] {
                fm |= 1u64.wrapping_shl(fs as u32);
            }
            fs += 1;
        }
        if NUM_CKPT == 1 && fm == 0 && self.state_ckpt_boot[0] {
            fm = 1;
        }
        self.state_ckpt_free_mask = fm;
    }
}
