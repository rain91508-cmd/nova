//! CacheCtrlCL: centralized release/cbo coordinator, converted from `cache_ctrl_cl.py`.
//!
//! Spec: `CacheCtrl_Block_Spec.md` §§0–6 (invariants I1–I6):
//! - Release path: FIFO queue of departed 64B line addresses (`evict_notify` ->
//!   registered -> 1/cycle `release` with `rdy()` backpressure).
//!   PL2 external-invalidation events (`release_event`, PL2 spec
//!   1.2/5.4) share the FIFO with their snoop identity; the LSQ
//!   acceptance (`release_ack_in`) returns to PL2 on
//!   `release_ack_out`. Plain departures carry `RELEASE_ID_NONE`
//!   and owe no acknowledgment. Exactly one event per external
//!   invalidation reaches the LSQ through this queue.
//! - Command path: one in-flight `CacheCtrlCmd` (`INVAL`/`CLEAN`/`FLUSH`,
//!   64B-aligned) fanned out verbatim to `cache_ctrl_cmd_l1d` and
//!   `cache_ctrl_cmd_pl2`; registered ack intake (`cache_ctrl_ack_l1d`,
//!   `cache_ctrl_ack_pl2`, asserting tag echo) aggregates into one
//!   `cache_ctrl_ack{tag}` after BOTH targets ack.

use crate::cl::params::CACHE_BLK_SIZE;
use crate::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, EvictNotify, ReleaseAck, ReleaseEvent, CBO_CLEAN, CBO_FLUSH,
    CBO_INVAL, CBO_INVAL_DESTRUCTIVE, RELEASE_EVENT_EMPTY, RELEASE_ID_NONE,
};
use ratchet::{cl_component, cl_impl, Caller, ClTrace, Pending};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct CmdRecord {
    pub space: u8,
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
    space: 0,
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
    // Release FIFO state: (line, snoop identity) entries.
    #[state(default = [RELEASE_EVENT_EMPTY; RELEASE_Q_DEPTH])]
    pub state_release_data: [ReleaseEvent; RELEASE_Q_DEPTH],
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
    pending_release_event: Pending<ReleaseEvent>,
    #[pending]
    pending_release_ack: Pending<ReleaseAck>,
    // LSQ release acknowledgment held until PL2 accepts it.
    #[state(default = None)]
    state_release_ack_hold: Option<ReleaseAck>,
    #[pending]
    next_release_ack_pop: Pending<bool>,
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
    pub release: Caller<ReleaseEvent, ()>,
    /// LSQ release acceptance returned to PL2 (PL2 spec 1.2).
    #[caller]
    pub release_ack_out: Caller<ReleaseAck, ()>,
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
    #[callee(rdy = !self.pending_evict.valid() && self.state_release_count + (self.pending_release_event.valid() as usize) < RELEASE_Q_DEPTH)]
    pub fn evict_notify(&mut self, msg: EvictNotify) {
        assert!(
            (msg.line_addr & ((CACHE_LINE_WIDTH as u64) - 1)) == 0,
            "CacheCtrlCL: evict_notify line_addr {:#x} not aligned to {CACHE_LINE_WIDTH}",
            msg.line_addr
        );
        self.pending_evict.set(msg);
    }

    /// PL2 external-invalidation release event (PL2 spec 5.4).
    /// Independent capacity from demand responses: the event
    /// path never waits behind a demand response.
    #[callee(rdy = !self.pending_release_event.valid() && self.state_release_count + (self.pending_evict.valid() as usize) < RELEASE_Q_DEPTH)]
    pub fn release_event(&mut self, msg: ReleaseEvent) {
        assert!(
            (msg.line_addr & ((CACHE_LINE_WIDTH as u64) - 1)) == 0,
            "CacheCtrlCL: release_event line_addr {:#x} not aligned to {CACHE_LINE_WIDTH}",
            msg.line_addr
        );
        assert!(
            msg.snoop_id != RELEASE_ID_NONE,
            "CacheCtrlCL: release_event carries the no-ack sentinel identity"
        );
        self.pending_release_event.set(msg);
    }

    /// LSQ accepted a release event; forward the identity to PL2.
    #[callee(rdy = !self.pending_release_ack.valid() && self.state_release_ack_hold.is_none())]
    pub fn release_ack_in(&mut self, msg: ReleaseAck) {
        self.pending_release_ack.set(msg);
    }

    #[callee(rdy = !self.pending_ctrl_cmd.valid())]
    pub fn cache_ctrl_cmd(&mut self, msg: CacheCtrlCmd) {
        assert!(
            msg.op == CBO_INVAL
                || msg.op == CBO_CLEAN
                || msg.op == CBO_FLUSH
                || msg.op == CBO_INVAL_DESTRUCTIVE,
            "CacheCtrlCL: invalid CBO op {} (must be INVAL=1, CLEAN=2, FLUSH=3, or INVAL_DESTRUCTIVE=5)",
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
            // The L1D local action for a destructive INVAL is
            // the plain INVAL action (discard + invalidate);
            // the destructive permission itself is PL2's
            // external-maintenance input (PL2 spec 3.8).
            self.cache_ctrl_cmd_l1d.call(CacheCtrlCmd {
                space: cmd.space,
                op: if cmd.op == CBO_INVAL_DESTRUCTIVE {
                    CBO_INVAL
                } else {
                    cmd.op
                },
                line_addr: cmd.line_addr,
                tag: cmd.tag,
            });
            st.sent_l1d = true;
        }
        if !cmd.sent_pl2 && self.cache_ctrl_cmd_pl2.rdy() {
            self.cache_ctrl_cmd_pl2.call(CacheCtrlCmd {
                space: cmd.space,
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
            let ev = self.state_release_data[self.state_release_head];
            self.release.call(ev);
            self.next_release_pop_count.set(1);
        }
        if let Some(ack) = self.state_release_ack_hold {
            if self.release_ack_out.rdy() {
                self.release_ack_out.call(ack);
                self.next_release_ack_pop.set(true);
            }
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
            // A snoop departure notice carries its snoop
            // identity: it is the one LSQ release event for a
            // resident line (L1DCache spec 3.10), so the LSQ
            // acceptance acknowledgment returns to PL2. Plain
            // departures carry `RELEASE_ID_NONE`.
            self.state_release_data[slot] = ReleaseEvent {
                space: pe.space,
                line_addr: pe.line_addr,
                snoop_id: pe.snoop_id,
            };
            self.state_release_count += 1;
        }
        if let Some(ev) = self.pending_release_event.try_consume() {
            let slot = (self.state_release_head + self.state_release_count) % RELEASE_Q_DEPTH;
            self.state_release_data[slot] = ev;
            self.state_release_count += 1;
        }
        assert!(self.state_release_count <= RELEASE_Q_DEPTH);
        if let Some(pop) = self.next_release_ack_pop.try_consume() {
            if pop {
                self.state_release_ack_hold = None;
            }
        }
        if self.state_release_ack_hold.is_none() {
            if let Some(ack) = self.pending_release_ack.try_consume() {
                self.state_release_ack_hold = Some(ack);
            }
        }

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
                    space: pc.space,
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

/// Boundary sink for the release acknowledgment in block tests
/// that do not drive the snoop path.
#[cl_component]
pub struct ReleaseAckSinkCL {
    #[state(default = 0)]
    pub state_count: usize,
    #[pending]
    q: ratchet::PendingBatch<ReleaseAck, 8>,
}

impl ReleaseAckSinkCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl ReleaseAckSinkCL {
    #[callee]
    pub fn release_ack_in(&mut self, _m: ReleaseAck) {
        self.q.push(_m);
    }
    #[commit]
    pub fn commit(&mut self) {
        for _ in self.q.drain() {
            self.state_count += 1;
        }
    }
}

/// Bind the CacheCtrl release acknowledgment to a sink.
pub fn bind_release_ack_sink<const RELEASE_Q_DEPTH: usize, const CACHE_LINE_WIDTH: usize>(
    dut: &ratchet::CompHandle<CacheCtrlCL<RELEASE_Q_DEPTH, CACHE_LINE_WIDTH>>,
    sink: &ratchet::CompHandle<ReleaseAckSinkCL>,
) {
    ratchet::bind(
        &mut dut.borrow_mut().release_ack_out,
        sink,
        ReleaseAckSinkCL::release_ack_in_ref(),
    );
}
