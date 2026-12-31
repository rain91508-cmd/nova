//! Block-level tests for CacheCtrlCL (CC-1x / CC-2x / CC-3x / CC-4x),
//! converted from `o3-block-tests/CacheCtrl/test_cache_ctrl_{cmd,release}.py`.

use nova::cl::cache_ctrl::{bind_release_ack_sink, CacheCtrlCL, ReleaseAckSinkCL};
use nova::cl::types::{
    RELEASE_ID_NONE,
    CacheCtrlAck, CacheCtrlCmd, EvictNotify, ReleaseEvent, CACHE_CTRL_ACK_EMPTY,
    CACHE_CTRL_CMD_EMPTY, CBO_CLEAN, CBO_FLUSH, CBO_INVAL, RELEASE_EVENT_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim};

#[cl_component]
struct EvictSink {
    #[state(default = false)]
    pub stall: bool,
    #[state(default = [RELEASE_EVENT_EMPTY; 32])]
    pub items: [ReleaseEvent; 32],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub in_q: PendingBatch<ReleaseEvent, 32>,
}
impl EvictSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl EvictSink {
    #[callee(rdy = !self.stall)]
    pub fn recv(&mut self, msg: ReleaseEvent) {
        self.in_q.push(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        for msg in self.in_q.drain() {
            if self.len < 32 {
                self.items[self.len] = msg;
                self.len += 1;
            }
        }
    }
}

#[cl_component]
struct CmdSink {
    #[state(default = false)]
    pub stall: bool,
    #[state(default = [CACHE_CTRL_CMD_EMPTY; 32])]
    pub items: [CacheCtrlCmd; 32],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub in_q: PendingBatch<CacheCtrlCmd, 32>,
}
impl CmdSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl CmdSink {
    #[callee(rdy = !self.stall)]
    pub fn recv(&mut self, msg: CacheCtrlCmd) {
        self.in_q.push(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        for msg in self.in_q.drain() {
            if self.len < 32 {
                self.items[self.len] = msg;
                self.len += 1;
            }
        }
    }
}

#[cl_component]
struct AckSink {
    #[state(default = false)]
    pub stall: bool,
    #[state(default = [CACHE_CTRL_ACK_EMPTY; 32])]
    pub items: [CacheCtrlAck; 32],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub in_q: PendingBatch<CacheCtrlAck, 32>,
}
impl AckSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl AckSink {
    #[callee(rdy = !self.stall)]
    pub fn recv(&mut self, msg: CacheCtrlAck) {
        self.in_q.push(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        for msg in self.in_q.drain() {
            if self.len < 32 {
                self.items[self.len] = msg;
                self.len += 1;
            }
        }
    }
}

struct Harness<const Q: usize = 8> {
    sim: Sim,
    dut: CompHandle<CacheCtrlCL<Q, 64>>,
    rel_sink: CompHandle<EvictSink>,
    l1d_sink: CompHandle<CmdSink>,
    pl2_sink: CompHandle<CmdSink>,
    ack_sink: CompHandle<AckSink>,
    evict_in: Caller<EvictNotify, ()>,
    cmd_in: Caller<CacheCtrlCmd, ()>,
    ack_l1d_in: Caller<CacheCtrlAck, ()>,
    ack_pl2_in: Caller<CacheCtrlAck, ()>,
}

impl<const Q: usize> Harness<Q> {
    fn new(seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let dut = sim.add_named("cache_ctrl", CacheCtrlCL::<Q, 64>::construct());
        let rel_sink = sim.add_named("rel_sink", EvictSink::construct());
        let l1d_sink = sim.add_named("l1d_sink", CmdSink::construct());
        let pl2_sink = sim.add_named("pl2_sink", CmdSink::construct());
        let ack_sink = sim.add_named("ack_sink", AckSink::construct());
        let rel_ack_sink = sim.add_named("rel_ack_sink", ReleaseAckSinkCL::construct());
        bind_release_ack_sink(&dut, &rel_ack_sink);

        {
            let mut d = dut.borrow_mut();
            bind(&mut d.release, &rel_sink, EvictSink::recv_ref());
            bind(&mut d.cache_ctrl_cmd_l1d, &l1d_sink, CmdSink::recv_ref());
            bind(&mut d.cache_ctrl_cmd_pl2, &pl2_sink, CmdSink::recv_ref());
            bind(&mut d.cache_ctrl_ack, &ack_sink, AckSink::recv_ref());
        }

        let mut evict_in = Caller::unbound();
        let mut cmd_in = Caller::unbound();
        let mut ack_l1d_in = Caller::unbound();
        let mut ack_pl2_in = Caller::unbound();
        bind(&mut evict_in, &dut, CacheCtrlCL::<Q, 64>::evict_notify_ref());
        bind(&mut cmd_in, &dut, CacheCtrlCL::<Q, 64>::cache_ctrl_cmd_ref());
        bind(
            &mut ack_l1d_in,
            &dut,
            CacheCtrlCL::<Q, 64>::cache_ctrl_ack_l1d_ref(),
        );
        bind(
            &mut ack_pl2_in,
            &dut,
            CacheCtrlCL::<Q, 64>::cache_ctrl_ack_pl2_ref(),
        );
        sim.declare_external(&evict_in);
        sim.declare_external(&cmd_in);
        sim.declare_external(&ack_l1d_in);
        sim.declare_external(&ack_pl2_in);
        sim.elaborate().expect("elaborate CacheCtrlCL");

        Harness {
            sim,
            dut,
            rel_sink,
            l1d_sink,
            pl2_sink,
            ack_sink,
            evict_in,
            cmd_in,
            ack_l1d_in,
            ack_pl2_in,
        }
    }

    fn tick(&mut self) {
        self.sim.tick();
    }

    fn releases(&self) -> Vec<u64> {
        let b = self.rel_sink.borrow();
        let mut out: Vec<u64> = b.items[..b.len].iter().map(|e| e.line_addr).collect();
        out.extend(b.in_q.as_slice().iter().map(|e| e.line_addr));
        out
    }

    fn ack_tags(&self) -> Vec<u16> {
        let b = self.ack_sink.borrow();
        let mut out: Vec<u16> = b.items[..b.len].iter().map(|a| a.tag).collect();
        out.extend(b.in_q.as_slice().iter().map(|a| a.tag));
        out
    }

    fn cmds_of(sink: &CompHandle<CmdSink>) -> Vec<CacheCtrlCmd> {
        let b = sink.borrow();
        let mut out = b.items[..b.len].to_vec();
        out.extend_from_slice(b.in_q.as_slice());
        out
    }
}

#[test]
fn test_cc1_release_fifo_order_rate_and_backpressure() {
    let mut h = Harness::<4>::new(None);
    h.rel_sink.borrow_mut().stall = true;

    for la in [0x40u64, 0x80, 0xC0, 0x100] {
        let ev = h.evict_in.clone();
        h.sim.tick_with(|| ev.call(EvictNotify { space: 0, line_addr: la, snoop_id: RELEASE_ID_NONE }));
    }
    h.tick();
    assert_eq!(h.dut.borrow().state_release_count, 4);
    assert!(!h.evict_in.rdy()); // full queue deasserts rdy
    assert!(h.releases().is_empty());

    // Release 1 per cycle in FIFO order.
    h.rel_sink.borrow_mut().stall = false;
    h.tick();
    assert_eq!(h.releases(), vec![0x40]);
    h.tick();
    assert_eq!(h.releases(), vec![0x40, 0x80]);
    h.tick();
    h.tick();
    h.tick();
    assert_eq!(h.releases(), vec![0x40, 0x80, 0xC0, 0x100]);
    assert!(h.evict_in.rdy());
}

#[test]
fn test_cc2_cc3_fanout_slow_target_and_aggregate_ack() {
    let mut h = Harness::<8>::new(None);
    h.l1d_sink.borrow_mut().stall = true;

    let cmd = CacheCtrlCmd {
        space: 0,
        op: CBO_FLUSH,
        line_addr: 0x12340,
        tag: 0x22,
    };
    let c = h.cmd_in.clone();
    h.sim.tick_with(|| c.call(cmd));
    h.tick(); // PL2 dispatches, L1D stalled
    assert_eq!(Harness::<8>::cmds_of(&h.pl2_sink), vec![cmd]);
    assert!(Harness::<8>::cmds_of(&h.l1d_sink).is_empty());

    // PL2 acks early -> aggregate must NOT fire yet.
    let ap = h.ack_pl2_in.clone();
    h.sim.tick_with(|| ap.call(CacheCtrlAck { tag: 0x22 }));
    h.tick();
    h.tick();
    assert!(h.ack_tags().is_empty());

    // Unstall L1D -> receives identical cmd, then acks -> aggregate fires once!
    h.l1d_sink.borrow_mut().stall = false;
    h.tick();
    assert_eq!(Harness::<8>::cmds_of(&h.l1d_sink), vec![cmd]);

    let al = h.ack_l1d_in.clone();
    h.sim.tick_with(|| al.call(CacheCtrlAck { tag: 0x22 }));
    h.tick();
    assert_eq!(h.ack_tags(), vec![0x22]);
    // Quiescence: never fires twice.
    h.tick();
    h.tick();
    assert_eq!(h.ack_tags(), vec![0x22]);
    assert!(!h.dut.borrow().state_cmd.valid);
}

#[test]
fn test_cc4_reset_and_independent_paths() {
    let mut h = Harness::<8>::new(None);
    let ev = h.evict_in.clone();
    let cm = h.cmd_in.clone();
    h.sim.tick_with(|| {
        ev.call(EvictNotify { space: 0, line_addr: 0x40, snoop_id: RELEASE_ID_NONE });
        cm.call(CacheCtrlCmd {
            space: 0,
            op: CBO_INVAL,
            line_addr: 0x80,
            tag: 9,
        });
    });
    h.tick();
    assert_eq!(h.releases(), vec![0x40]);
    assert_eq!(Harness::<8>::cmds_of(&h.l1d_sink).len(), 1);
    assert_eq!(Harness::<8>::cmds_of(&h.pl2_sink).len(), 1);

    // Reset drops in-flight cmd; fresh CLEAN completes cleanly.
    h.sim.tick_reset();
    assert!(!h.dut.borrow().state_cmd.valid);
    assert_eq!(h.dut.borrow().state_release_count, 0);

    let cm2 = h.cmd_in.clone();
    h.sim.tick_with(|| {
        cm2.call(CacheCtrlCmd {
            space: 0,
            op: CBO_CLEAN,
            line_addr: 0xC0,
            tag: 15,
        });
    });
    h.tick();
    let al = h.ack_l1d_in.clone();
    let ap = h.ack_pl2_in.clone();
    h.sim.tick_with(|| {
        al.call(CacheCtrlAck { tag: 15 });
        ap.call(CacheCtrlAck { tag: 15 });
    });
    h.tick();
    assert_eq!(h.ack_tags(), vec![15]);
}

#[test]
#[should_panic(expected = "tag")]
fn test_cc306_wrong_tag_ack_panics() {
    let mut h = Harness::<8>::new(None);
    let cm = h.cmd_in.clone();
    h.sim.tick_with(|| {
        cm.call(CacheCtrlCmd {
            space: 0,
            op: CBO_INVAL,
            line_addr: 0x40,
            tag: 5,
        });
    });
    h.tick();
    let al = h.ack_l1d_in.clone();
    h.sim.tick_with(|| al.call(CacheCtrlAck { tag: 6 }));
    h.tick();
}

#[test]
#[should_panic(expected = "not aligned")]
fn test_cc108_unaligned_evict_panics() {
    let mut h = Harness::<8>::new(None);
    let ev = h.evict_in.clone();
    h.sim.tick_with(|| ev.call(EvictNotify { space: 0, line_addr: 0x41, snoop_id: RELEASE_ID_NONE }));
}

#[test]
fn test_schedule_seed_invariance_and_fst_trace() {
    fn run(seed: Option<u64>) -> (Vec<u64>, Vec<u16>) {
        let mut h = Harness::<8>::new(seed);
        let ev = h.evict_in.clone();
        let cm = h.cmd_in.clone();
        h.sim.tick_with(|| {
            ev.call(EvictNotify { space: 0, line_addr: 0x40, snoop_id: RELEASE_ID_NONE });
            cm.call(CacheCtrlCmd {
                space: 0,
                op: CBO_INVAL,
                line_addr: 0x80,
                tag: 3,
            });
        });
        h.tick();
        let al = h.ack_l1d_in.clone();
        let ap = h.ack_pl2_in.clone();
        h.sim.tick_with(|| {
            al.call(CacheCtrlAck { tag: 3 });
            ap.call(CacheCtrlAck { tag: 3 });
        });
        h.tick();
        (h.releases(), h.ack_tags())
    }
    assert_eq!(run(None), run(Some(42)));
    assert_eq!(run(None), run(Some(7)));

    let mut h = Harness::<8>::new(None);
    let path = std::env::temp_dir().join("nova_cache_ctrl_trace.fst");
    h.sim.trace_fst(&path).expect("trace starts");
    let ev = h.evict_in.clone();
    h.sim.tick_with(|| ev.call(EvictNotify { space: 0, line_addr: 0x40, snoop_id: RELEASE_ID_NONE }));
    h.tick();
    h.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
}
