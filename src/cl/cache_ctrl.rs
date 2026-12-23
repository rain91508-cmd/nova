//! CacheCtrlCL: centralized release/cbo coordinator, converted from `cache_ctrl_cl.py`.
//!
//! Spec: `CacheCtrl_Block_Spec.md` §§0–6 (invariants I1–I6):
//! - Release path: FIFO queue of departed 64B line addresses (`evict_notify` ->
//!   registered -> 1/cycle `release` with `rdy()` backpressure).
//! - Command path: one in-flight `CacheCtrlCmd` (`INVAL`/`CLEAN`/`FLUSH`,
//!   64B-aligned) fanned out verbatim to `cache_ctrl_cmd_l1d` and
//!   `cache_ctrl_cmd_pl2`; registered ack intake (`cache_ctrl_ack_l1d`,
//!   `cache_ctrl_ack_pl2`, asserting tag echo) aggregates into one
//!   `cache_ctrl_ack{tag}` after BOTH targets ack.

use crate::cl::params::CACHE_BLK_SIZE;
use crate::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, EvictNotify, CBO_CLEAN, CBO_FLUSH, CBO_INVAL,
};
use ratchet::{cl_component, cl_impl, Caller, ClTrace, Pending};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct CmdRecord {
    pub valid: bool,
    pub op: u8,
    pub line_addr: u64,
    pub tag: u16,
    pub sent_l1d: bool,
    pub sent_pl2: bool,
    pub acked_l1d: bool,
    pub acked_pl2: bool,
}

pub const CMD_RECORD_EMPTY: CmdRecord = CmdRecord {
    valid: false,
    op: 0,
    line_addr: 0,
    tag: 0,
    sent_l1d: false,
    sent_pl2: false,
    acked_l1d: false,
    acked_pl2: false,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct CmdStaging {
    sent_l1d: bool,
    sent_pl2: bool,
    clear: bool,
}

#[cl_component]
pub struct CacheCtrlCL<
    const RELEASE_Q_DEPTH: usize = 8,
    const CACHE_LINE_WIDTH: usize = CACHE_BLK_SIZE,
> {
    // Release FIFO state.
    #[state(default = [0; RELEASE_Q_DEPTH])]
    pub state_release_data: [u64; RELEASE_Q_DEPTH],
    #[state(default = 0)]
    pub state_release_head: usize,
    #[state(default = 0)]
    pub state_release_count: usize,

    // In-flight command record (I2: at most one command dispatched at a time).
    #[state(default = CMD_RECORD_EMPTY)]
    pub state_cmd: CmdRecord,

    // Layer 1 pending intake slots (each has a single callee writer).
    #[pending]
    pending_evict: Pending<EvictNotify>,
    #[pending]
    pending_ctrl_cmd: Pending<CacheCtrlCmd>,
    #[pending]
    pending_ack_l1d: Pending<CacheCtrlAck>,
    #[pending]
    pending_ack_pl2: Pending<CacheCtrlAck>,

    // Next-state staging slots (single #[once] writer each).
    #[pending]
    next_release_pop_count: Pending<usize>,
    #[pending]
    next_cmd_st: Pending<CmdStaging>,

    // Caller outputs.
    #[caller]
    pub release: Caller<EvictNotify, ()>,
    #[caller]
    pub cache_ctrl_cmd_l1d: Caller<CacheCtrlCmd, ()>,
    #[caller]
    pub cache_ctrl_cmd_pl2: Caller<CacheCtrlCmd, ()>,
    #[caller]
    pub cache_ctrl_ack: Caller<CacheCtrlAck, ()>,
}

impl<const RELEASE_Q_DEPTH: usize, const CACHE_LINE_WIDTH: usize>
    CacheCtrlCL<RELEASE_Q_DEPTH, CACHE_LINE_WIDTH>
{
    pub fn construct() -> Self {
        assert!(
            RELEASE_Q_DEPTH >= 2 && RELEASE_Q_DEPTH.is_power_of_two(),
            "CacheCtrlCL: RELEASE_Q_DEPTH must be a power of two >= 2, got {RELEASE_Q_DEPTH}"
        );
        assert!(
            CACHE_LINE_WIDTH > 0 && CACHE_LINE_WIDTH.is_power_of_two(),
            "CacheCtrlCL: CACHE_LINE_WIDTH must be a power of two, got {CACHE_LINE_WIDTH}"
        );
        Self::cl_new()
    }
}

#[cl_impl]
impl<const RELEASE_Q_DEPTH: usize, const CACHE_LINE_WIDTH: usize>
    CacheCtrlCL<RELEASE_Q_DEPTH, CACHE_LINE_WIDTH>
{
    #[callee(rdy = !self.pending_evict.valid() && self.state_release_count < RELEASE_Q_DEPTH)]
    pub fn evict_notify(&mut self, msg: EvictNotify) {
        assert!(
            (msg.line_addr & ((CACHE_LINE_WIDTH as u64) - 1)) == 0,
            "CacheCtrlCL: evict_notify line_addr {:#x} not aligned to {CACHE_LINE_WIDTH}",
            msg.line_addr
        );
        self.pending_evict.set(msg);
    }

    #[callee(rdy = !self.pending_ctrl_cmd.valid())]
    pub fn cache_ctrl_cmd(&mut self, msg: CacheCtrlCmd) {
        assert!(
            msg.op == CBO_INVAL || msg.op == CBO_CLEAN || msg.op == CBO_FLUSH,
            "CacheCtrlCL: invalid CBO op {} (must be INVAL=1, CLEAN=2, or FLUSH=3)",
            msg.op
        );
        assert!(
            (msg.line_addr & ((CACHE_LINE_WIDTH as u64) - 1)) == 0,
            "CacheCtrlCL: cache_ctrl_cmd line_addr {:#x} not aligned to {CACHE_LINE_WIDTH}",
            msg.line_addr
        );
        self.pending_ctrl_cmd.set(msg);
    }

    #[callee(rdy = !self.pending_ack_l1d.valid())]
    pub fn cache_ctrl_ack_l1d(&mut self, msg: CacheCtrlAck) {
        self.pending_ack_l1d.set(msg);
    }

    #[callee(rdy = !self.pending_ack_pl2.valid())]
    pub fn cache_ctrl_ack_pl2(&mut self, msg: CacheCtrlAck) {
        self.pending_ack_pl2.set(msg);
    }

    /// Command fan-out + aggregate-ack issue (§3.2/§3.3).
    #[once]
    pub fn up_once_cmd(&mut self) {
        let cmd = self.state_cmd;
        if !cmd.valid {
            return;
        }
        let mut st = CmdStaging {
            sent_l1d: false,
            sent_pl2: false,
            clear: false,
        };
        if !cmd.sent_l1d && self.cache_ctrl_cmd_l1d.rdy() {
            self.cache_ctrl_cmd_l1d.call(CacheCtrlCmd {
                op: cmd.op,
                line_addr: cmd.line_addr,
                tag: cmd.tag,
            });
            st.sent_l1d = true;
        }
        if !cmd.sent_pl2 && self.cache_ctrl_cmd_pl2.rdy() {
            self.cache_ctrl_cmd_pl2.call(CacheCtrlCmd {
                op: cmd.op,
                line_addr: cmd.line_addr,
                tag: cmd.tag,
            });
            st.sent_pl2 = true;
        }
        if cmd.acked_l1d && cmd.acked_pl2 && self.cache_ctrl_ack.rdy() {
            self.cache_ctrl_ack.call(CacheCtrlAck { tag: cmd.tag });
            st.clear = true;
        }
        if st.sent_l1d || st.sent_pl2 || st.clear {
            self.next_cmd_st.set(st);
        }
    }

    /// Release-queue drain (§3.1): one FIFO pop per cycle, rdy-guarded.
    #[once]
    pub fn up_once_drain(&mut self) {
        if self.state_release_count > 0 && self.release.rdy() {
            let line_addr = self.state_release_data[self.state_release_head];
            self.release.call(EvictNotify { line_addr });
            self.next_release_pop_count.set(1);
        }
    }

    #[commit]
    pub fn commit(&mut self) {
        // 1. Release queue: pops first, then buffered evict_notify (§3.1).
        if let Some(pop_n) = self.next_release_pop_count.try_consume() {
            self.state_release_head = (self.state_release_head + pop_n) % RELEASE_Q_DEPTH;
            self.state_release_count -= pop_n;
        }
        if let Some(pe) = self.pending_evict.try_consume() {
            let slot = (self.state_release_head + self.state_release_count) % RELEASE_Q_DEPTH;
            self.state_release_data[slot] = pe.line_addr;
            self.state_release_count += 1;
        }
        assert!(self.state_release_count <= RELEASE_Q_DEPTH);

        // 2. Command record: completion, registered ack intake, intake load.
        let mut cmd = self.state_cmd;
        if let Some(st) = self.next_cmd_st.try_consume() {
            if st.clear {
                cmd = CMD_RECORD_EMPTY;
            } else {
                if st.sent_l1d {
                    cmd.sent_l1d = true;
                }
                if st.sent_pl2 {
                    cmd.sent_pl2 = true;
                }
            }
        }
        if let Some(a) = self.pending_ack_l1d.try_consume() {
            assert!(
                cmd.valid && a.tag == cmd.tag,
                "CacheCtrlCL: cache_ctrl_ack_l1d tag {} without matching in-flight cmd (valid={}, tag={})",
                a.tag,
                cmd.valid,
                cmd.tag
            );
            cmd.acked_l1d = true;
        }
        if let Some(a) = self.pending_ack_pl2.try_consume() {
            assert!(
                cmd.valid && a.tag == cmd.tag,
                "CacheCtrlCL: cache_ctrl_ack_pl2 tag {} without matching in-flight cmd (valid={}, tag={})",
                a.tag,
                cmd.valid,
                cmd.tag
            );
            cmd.acked_pl2 = true;
        }
        if !cmd.valid {
            if let Some(pc) = self.pending_ctrl_cmd.try_consume() {
                cmd = CmdRecord {
                    valid: true,
                    op: pc.op,
                    line_addr: pc.line_addr,
                    tag: pc.tag,
                    sent_l1d: false,
                    sent_pl2: false,
                    acked_l1d: false,
                    acked_pl2: false,
                };
            }
        }
        self.state_cmd = cmd;
    }
}
