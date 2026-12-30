//! DCache spec slice B composed tests: freshness (undrained
//! L1D/Sbuffer stores visible to PL2 ICache/MMU/PTE service),
//! PMA access class on `pl2_mem`, prefetch source/consumer wiring
//! (IPF/DPF boundary port, its `ENABLE`/`PREFETCH_PORT` inclusion
//! switch, ICache install consumer, feedback),
//! and async-fault recorder IRQ delivery (mip.MEIP).
//!
//! Undrained stores are staged by poking Sbuffer entries behind a
//! clog of older ordered entries (one drain per cycle), so the
//! target entry is still undrained when PL2 service emits; the
//! expected values come from the poked store bytes, not RAM.

use nova::cl::bac_v2::BACV2;
use nova::cl::l1dcache::SbufEntry;
use nova::cl::o3_cpu::{O3Cpu, PrefetchPortCL};
use nova::cl::params::{DCACHE_READ_PORTS, L2_HIT_LAT};
use nova::cl::pl2_cache::{
    PL2CacheCL, PrefetchReq, PF_ATTR_CACHEABLE, PF_DEST_ICACHE, PF_DEST_L1D, PF_EV_DELIVERED,
};
use nova::cl::types::{
    CacheLineBytes, ICacheMemResp, MMUADResp, MMUADWrite, MMUPL2Req, PL2MemReq, PL2MemResp,
    CACHE_LINE_ZERO, MEM_ACCESS_FETCH, MEM_ACCESS_STORE, MEM_ACCESS_WALKER, PL2_MEM_RESP_EMPTY,
    REG_CLASS_INT,
};
use nova::tb::cachehier_tb::{CacheHierConfig, O3CoreCachehierTb};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim, TapReceiver};

const RAM_LINES: usize = 8192; // 512 KiB

#[cl_component]
struct RamCL {
    #[state(default = [CACHE_LINE_ZERO; RAM_LINES])]
    pub mem: [CacheLineBytes; RAM_LINES],
    #[state(default = [PL2_MEM_RESP_EMPTY; 8])]
    st_resp: [PL2MemResp; 8],
    #[state(default = 0)]
    st_len: usize,
    #[pending]
    q: PendingBatch<PL2MemReq, 8>,
    #[caller]
    pub pl2_mem_resp: Caller<PL2MemResp, ()>,
}

impl RamCL {
    fn construct() -> Self {
        Self::cl_new()
    }
    fn write_word(&mut self, paddr: u64, word: u32) {
        let line = ((paddr >> 6) as usize) % RAM_LINES;
        let off = (paddr & 63) as usize;
        self.mem[line][off..off + 4].copy_from_slice(&word.to_le_bytes());
    }
    fn write_u64(&mut self, paddr: u64, v: u64) {
        let line = ((paddr >> 6) as usize) % RAM_LINES;
        let off = (paddr & 63) as usize;
        self.mem[line][off..off + 8].copy_from_slice(&v.to_le_bytes());
    }
}

#[cl_impl]
impl RamCL {
    #[callee]
    pub fn pl2_mem_req(&mut self, req: PL2MemReq) {
        self.q.push(req);
    }
    #[once]
    pub fn up_respond(&mut self) {
        let mut j = 0;
        while j < self.st_len {
            if self.pl2_mem_resp.rdy() {
                self.pl2_mem_resp.call(self.st_resp[j]);
            }
            j += 1;
        }
    }
    #[commit]
    pub fn commit(&mut self) {
        self.st_len = 0;
        for req in self.q.drain() {
            let line_idx = ((req.paddr >> 6) as usize) % RAM_LINES;
            if req.is_write {
                let off = (req.paddr & 63) as usize;
                let sz = (req.size as usize).min(64 - off);
                let mut bi = 0;
                while bi < sz {
                    self.mem[line_idx][off + bi] = req.data[bi];
                    bi += 1;
                }
            }
            if self.st_len < 8 {
                self.st_resp[self.st_len] = PL2MemResp {
                    id: req.id,
                    data: if req.is_write {
                        CACHE_LINE_ZERO
                    } else {
                        self.mem[line_idx]
                    },
                    error: false,
                    exok: false,
                };
                self.st_len = self.st_len.wrapping_add(1);
            }
        }
    }
}

/// Sink for the standalone prefetch-port test: counts forwarded
/// IPF/DPF requests and answers the ICache epoch query.
#[cl_component]
struct PrefetchSinkCL {
    #[state(default = 0)]
    pub state_epoch: u64,
    #[state(default = 0)]
    pub state_len: usize,
    #[pending]
    q: PendingBatch<PrefetchReq, 4>,
}

impl PrefetchSinkCL {
    fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl PrefetchSinkCL {
    #[callee]
    pub fn recv(&mut self, req: PrefetchReq) {
        self.q.push(req);
    }
    #[callee]
    pub fn epoch_query(&self) -> u64 {
        self.state_epoch
    }
    #[commit]
    pub fn commit(&mut self) {
        for _ in self.q.drain() {
            self.state_len += 1;
        }
    }
}

/// Standalone `PrefetchPortCL<ENABLE>` against `PrefetchSinkCL`:
/// returns `(ipf_rdy, dpf_rdy, forwarded)`. The enabled port is
/// driven with one IPF and one DPF request; the disabled port
/// additionally gets queued entries poked in, which must still
/// not forward.
fn prefetch_port_intake<const ENABLE: bool>() -> (bool, bool, usize) {
    let mut sim = Sim::new();
    sim.set_sched_seed(42);
    let port = sim.add_named("prefetch_port", PrefetchPortCL::<ENABLE>::construct());
    let ipf_sink = sim.add_named("ipf_sink", PrefetchSinkCL::construct());
    let dpf_sink = sim.add_named("dpf_sink", PrefetchSinkCL::construct());
    {
        let mut pf = port.borrow_mut();
        bind(&mut pf.ipf_req_out, &ipf_sink, PrefetchSinkCL::recv_ref());
        bind(&mut pf.dpf_req_out, &dpf_sink, PrefetchSinkCL::recv_ref());
        bind(
            &mut pf.ic_epoch_query,
            &ipf_sink,
            PrefetchSinkCL::epoch_query_ref(),
        );
    }
    let mut ipf_in: Caller<PrefetchReq, ()> = Caller::unbound();
    bind(
        &mut ipf_in,
        &port,
        PrefetchPortCL::<ENABLE>::ipf_req_in_ref(),
    );
    sim.declare_external(&ipf_in);
    let mut dpf_in: Caller<PrefetchReq, ()> = Caller::unbound();
    bind(
        &mut dpf_in,
        &port,
        PrefetchPortCL::<ENABLE>::dpf_req_in_ref(),
    );
    sim.declare_external(&dpf_in);
    sim.elaborate().expect("elaborate PrefetchPortCL");
    sim.tick();
    let ready = (ipf_in.rdy(), dpf_in.rdy());
    if ENABLE {
        let ipf_in = ipf_in.clone();
        let dpf_in = dpf_in.clone();
        sim.tick_with(|| {
            ipf_in.call(PrefetchReq {
                line_addr: 0x3000,
                destination: PF_DEST_ICACHE,
                attributes: PF_ATTR_CACHEABLE,
                source_id: 7,
                epoch: 0,
            });
            dpf_in.call(PrefetchReq {
                line_addr: 0x4000,
                destination: PF_DEST_L1D,
                attributes: PF_ATTR_CACHEABLE,
                source_id: 9,
                epoch: 0,
            });
        });
    } else {
        port.borrow_mut().st_ipf_count = 1;
        port.borrow_mut().st_dpf_count = 1;
    }
    for _ in 0..4 {
        sim.tick();
    }
    let forwarded = ipf_sink.borrow().state_len + dpf_sink.borrow().state_len;
    (ready.0, ready.1, forwarded)
}

struct Harness {
    sim: Sim,
    cpu: O3Cpu<1, 32, 16, 16>,
    ram: CompHandle<RamCL>,
    set_pc: Caller<(usize, u64), ()>,
    ipf_in: Caller<PrefetchReq, ()>,
    dpf_in: Caller<PrefetchReq, ()>,
    irq_clear: Caller<(), ()>,
    ic_resp_tap: TapReceiver<ICacheMemResp, ()>,
    mem_req_tap: TapReceiver<PL2MemReq, ()>,
    mmu_req_tap: TapReceiver<MMUPL2Req, ()>,
    ad_resp_tap: TapReceiver<MMUADResp, ()>,
}

fn harness(ram_init: RamCL) -> Harness {
    type Pl2T = PL2CacheCL<32, 4, 8, 8, 4, 2, 8, DCACHE_READ_PORTS, L2_HIT_LAT, 32>;
    let mut sim = Sim::new();
    sim.set_sched_seed(42);
    let cpu: O3Cpu<1, 32, 16, 16> = O3Cpu::build(&mut sim, "cpu", 1, false);
    let ram = sim.add_named("ram", ram_init);
    bind(
        &mut cpu.pl2.borrow_mut().pl2_mem_req,
        &ram,
        RamCL::pl2_mem_req_ref(),
    );
    bind(
        &mut ram.borrow_mut().pl2_mem_resp,
        &cpu.pl2,
        Pl2T::pl2_mem_resp_ref(),
    );
    let mut set_pc: Caller<(usize, u64), ()> = Caller::unbound();
    bind(
        &mut set_pc,
        &cpu.core.frontend.bac,
        BACV2::<1>::set_pc_ref(),
    );
    sim.declare_external(&set_pc);
    let mut ipf_in: Caller<PrefetchReq, ()> = Caller::unbound();
    bind(
        &mut ipf_in,
        &cpu.prefetch_port,
        PrefetchPortCL::ipf_req_in_ref(),
    );
    sim.declare_external(&ipf_in);
    let mut dpf_in: Caller<PrefetchReq, ()> = Caller::unbound();
    bind(
        &mut dpf_in,
        &cpu.prefetch_port,
        PrefetchPortCL::dpf_req_in_ref(),
    );
    sim.declare_external(&dpf_in);
    let mut irq_clear: Caller<(), ()> = Caller::unbound();
    bind(
        &mut irq_clear,
        &cpu.async_fault_recorder,
        nova::cl::o3_cpu::AsyncFaultRecorderCL::irq_clear_ref(),
    );
    sim.declare_external(&irq_clear);
    let ic_resp_tap = sim.tap(&cpu.pl2.borrow().ic_mem_resp.clone(), "ic_mem_resp");
    let mem_req_tap = sim.tap(&cpu.pl2.borrow().pl2_mem_req.clone(), "pl2_mem_req");
    let mmu_req_tap = sim.tap(&cpu.mmu.borrow().mmu_pl2_req.clone(), "mmu_pl2_req");
    let ad_resp_tap = sim.tap(&cpu.pl2.borrow().mmu_pl2_ad_resp.clone(), "mmu_ad_resp");
    sim.elaborate().expect("elaborate composed O3Cpu + RamCL");
    Harness {
        sim,
        cpu,
        ram,
        set_pc,
        ipf_in,
        dpf_in,
        irq_clear,
        ic_resp_tap,
        mem_req_tap,
        mmu_req_tap,
        ad_resp_tap,
    }
}

fn xreg(h: &Harness, arch: usize) -> u64 {
    let rm = h.cpu.core.control.rename_map.borrow();
    let prf = h.cpu.core.iew.prf.borrow();
    prf.read_reg(0, rm.state_arch_map[0][REG_CLASS_INT][arch]) as u64
}

/// Poke a clog of older ordered Sbuffer entries plus the target
/// undrained entry (youngest stamp), so the target drains last.
fn poke_undrained(h: &Harness, line_addr: u64, data: CacheLineBytes, mask: u64) {
    let mut l1d = h.cpu.l1d.borrow_mut();
    for i in 0..15usize {
        l1d.state_sbuf[i] = SbufEntry {
            valid: true,
            line_addr: 0x3_0000 + (i as u64) * 64,
            line_data: CACHE_LINE_ZERO,
            line_mask: 0xFF,
            ordered: true,
            stamp: (i + 1) as u64,
        };
    }
    l1d.state_sbuf[15] = SbufEntry {
        valid: true,
        line_addr,
        line_data: data,
        line_mask: mask,
        ordered: true,
        stamp: 100,
    };
}

fn run<F: FnOnce() + Send + 'static>(f: F) {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(f)
        .expect("spawn")
        .join()
        .expect("thread panicked");
}

#[test]
fn freshness_fetch_sees_undrained_sbuffer_store() {
    run(|| {
        let mut ram = RamCL::construct();
        // RAM code at 0x2000: addi x5,x0,1; jal x0,0
        ram.write_word(0x2000, 0x0010_0293);
        ram.write_word(0x2004, 0x0000_006f);
        let mut h = harness(ram);
        // Undrained store overwrites word0 with addi x5,x0,7.
        let mut line = CACHE_LINE_ZERO;
        line[0..4].copy_from_slice(&0x0070_0293u32.to_le_bytes());
        poke_undrained(&h, 0x2000, line, 0xF);
        let set_pc = h.set_pc.clone();
        h.sim.tick_with(|| set_pc.call((0, 0x2000)));
        for _ in 0..200 {
            h.sim.tick();
        }
        assert_eq!(xreg(&h, 5), 7, "fetch must observe undrained store bytes");
        let mem_reqs: Vec<_> = h.mem_req_tap.drain().into_iter().map(|e| e.args).collect();
        assert!(
            mem_reqs.iter().any(|r| !r.is_write
                && (r.paddr & !63) == 0x2000
                && r.access_class == MEM_ACCESS_FETCH),
            "code fill must carry fetch PMA class: {mem_reqs:?}"
        );
    });
}

#[test]
fn freshness_walk_and_ad_cas_see_undrained_pte_store() {
    run(|| {
        // Sv39 root 0x1_0000 -> L1 0x1_1000 -> L0 0x1_2000.
        // Code leaf VA 0x1000 -> PA 0x1000 (V|R|X|A). Data leaf
        // VA 0x2000 exists ONLY as an undrained Sbuffer store
        // (RAM holds 0); A/D clear so the walk also takes the
        // Svadu CAS, which must defer until the store drains.
        let mut ram = RamCL::construct();
        let pte = |pa: u64, flags: u64| ((pa >> 12) << 10) | flags;
        ram.write_u64(0x1_0000, pte(0x1_1000, 0x1));
        ram.write_u64(0x1_1000, pte(0x1_2000, 0x1));
        ram.write_u64(0x1_2000 + 8, pte(0x1000, 0x1 | 0x2 | 0x8 | 0x40));
        ram.write_u64(0x2_0000, 42);
        // lui x3,2; ld x4,0(x3); jal x0,0
        ram.write_word(0x1000, 0x0000_21b7);
        ram.write_word(0x1004, 0x0001_8203);
        ram.write_word(0x1008, 0x0000_006f);
        let mut h = harness(ram);
        {
            let mut csr = h.cpu.core.iew.csr_file.borrow_mut();
            csr.csr[0].satp = (8u64 << 60) | (0x1_0000u64 >> 12);
            csr.csr[0].prv = 1;
        }
        let leaf = pte(0x2_0000, 0x1 | 0x2 | 0x4); // V|R|W, A/D clear
        let mut line = CACHE_LINE_ZERO;
        line[16..24].copy_from_slice(&leaf.to_le_bytes());
        poke_undrained(&h, 0x1_2000, line, 0xFF << 16);
        let set_pc = h.set_pc.clone();
        h.sim.tick_with(|| set_pc.call((0, 0x1000)));
        for _ in 0..400 {
            h.sim.tick();
        }
        assert_eq!(xreg(&h, 4), 42, "walk must observe undrained PTE store");
        let ad_resps: Vec<_> = h.ad_resp_tap.drain().into_iter().map(|e| e.args).collect();
        assert!(
            ad_resps.iter().any(|r| r.success && r.fault == 0),
            "A/D CAS must succeed after drain: {ad_resps:?}"
        );
        let mem_reqs: Vec<_> = h.mem_req_tap.drain().into_iter().map(|e| e.args).collect();
        // Walker fills carry walker class; the leaf line itself
        // arrives via the undrained store's merge fill (store
        // class), which is why no walker fill for 0x1_2000 exists.
        assert!(
            mem_reqs
                .iter()
                .any(|r| !r.is_write && r.access_class == MEM_ACCESS_WALKER),
            "PTE fills must carry walker PMA class"
        );
        assert!(
            mem_reqs.iter().any(|r| !r.is_write
                && (r.paddr & !63) == 0x1_2000
                && r.access_class == MEM_ACCESS_STORE),
            "undrained PTE store merge fill must carry store class"
        );
        let _ = h.mmu_req_tap.drain();
    });
}

#[test]
fn prefetch_port_enable_switch_gates_intake_and_forwarding() {
    run(|| {
        // Default (`ENABLE = true`, as in the composed harness
        // above): both intakes ready, both requests forward.
        let (ipf_rdy, dpf_rdy, forwarded) = prefetch_port_intake::<true>();
        assert!(ipf_rdy, "enabled port IPF intake must be ready");
        assert!(dpf_rdy, "enabled port DPF intake must be ready");
        assert_eq!(forwarded, 2, "enabled port forwards IPF and DPF");
        // Excluded (`ENABLE = false`, via `O3Cpu`'s
        // `PREFETCH_PORT`): intake never ready, and even queued
        // entries forward nothing.
        let (ipf_rdy, dpf_rdy, forwarded) = prefetch_port_intake::<false>();
        assert!(!ipf_rdy, "disabled port IPF intake must not be ready");
        assert!(!dpf_rdy, "disabled port DPF intake must not be ready");
        assert_eq!(forwarded, 0, "disabled port forwards nothing");
    });
}

#[test]
fn prefetch_ipf_installs_icache_and_dpf_delivers_l1d() {
    run(|| {
        let mut ram = RamCL::construct();
        // Code line 0x3000: addi x6,x0,9; jal x0,0
        ram.write_word(0x3000, 0x0090_0313);
        ram.write_word(0x3004, 0x0000_006f);
        ram.write_u64(0x4000, 0xBEEF);
        // Delay loop at 0x2000, then jal to the prefetched line:
        // set_pc is a seed, so the redirect is program control flow.
        ram.write_word(0x2000, 0x0320_0293); // addi x5,x0,50
        ram.write_word(0x2004, 0xfff2_8293); // addi x5,x5,-1
        ram.write_word(0x2008, 0xfe02_9ee3); // bne x5,x0,-4
        ram.write_word(0x200c, 0x7f50_006f); // jal x0,+0xff4 -> 0x3000
        let mut h = harness(ram);
        let set_pc0 = h.set_pc.clone();
        h.sim.tick_with(|| set_pc0.call((0, 0x2000)));
        for _ in 0..20 {
            h.sim.tick();
        }
        let ipf_in = h.ipf_in.clone();
        let dpf_in = h.dpf_in.clone();
        h.sim.tick_with(|| {
            ipf_in.call(PrefetchReq {
                line_addr: 0x3000,
                destination: PF_DEST_ICACHE,
                attributes: PF_ATTR_CACHEABLE,
                source_id: 7,
                epoch: 0, // stamped by the port from the ICache
            });
            dpf_in.call(PrefetchReq {
                line_addr: 0x4000,
                destination: PF_DEST_L1D,
                attributes: PF_ATTR_CACHEABLE,
                source_id: 9,
                epoch: 0,
            });
        });
        for _ in 0..120 {
            h.sim.tick();
        }
        assert!(
            h.cpu.icache.borrow().state_pf_installed >= 1,
            "IPF push must install in ICache"
        );
        assert_eq!(h.cpu.icache.borrow().state_pf_dropped, 0);
        {
            let pf = h.cpu.prefetch_port.borrow();
            assert!(
                pf.state_ipf_fb_log[..pf.state_ipf_fb_len]
                    .iter()
                    .any(|fb| fb.source_id == 7 && fb.event == PF_EV_DELIVERED),
                "IPF delivered feedback to source"
            );
            assert!(
                pf.state_dpf_fb_log[..pf.state_dpf_fb_len]
                    .iter()
                    .any(|fb| fb.source_id == 9 && fb.event == PF_EV_DELIVERED),
                "DPF delivered feedback to source"
            );
        }
        assert!(
            h.cpu.l1d.borrow().peek_line(0x4000).is_some(),
            "DPF line must be resident in L1D"
        );
        // The delay loop jumps to the prefetched line: hit, no
        // ICache service. Drain any service from the delay loop.
        let _ = h.ic_resp_tap.drain();
        for _ in 0..400 {
            h.sim.tick();
        }
        assert_eq!(xreg(&h, 6), 9, "prefetched code executes");
        let ic_resps: Vec<_> = h.ic_resp_tap.drain().into_iter().map(|e| e.args).collect();
        assert!(
            ic_resps.is_empty(),
            "prefetched line must hit without service: {ic_resps:?}"
        );
    });
}

#[test]
fn recorder_irq_drives_meip_and_handler_takes_it() {
    run(|| {
        let mut ram = RamCL::construct();
        // Main 0x1000: jal x0,0. Handler 0x5000: addi x7,x0,1; jal x0,0
        ram.write_word(0x1000, 0x0000_006f);
        ram.write_word(0x5000, 0x0010_0393);
        ram.write_word(0x5004, 0x0000_006f);
        let mut h = harness(ram);
        {
            let mut csr = h.cpu.core.iew.csr_file.borrow_mut();
            csr.csr[0].mtvec = 0x5000;
            csr.csr[0].mie = 1u64 << 11; // MEIE
            csr.csr[0].mstatus |= 1u64 << 3; // MIE
            csr.csr[0].prv = 3;
        }
        let set_pc = h.set_pc.clone();
        h.sim.tick_with(|| set_pc.call((0, 0x1000)));
        for _ in 0..60 {
            h.sim.tick();
        }
        // A recorded fault raises the level (record intake itself
        // is covered by neighbour_wiring; here the IRQ delivery
        // bind into mip.MEIP and Commit capture are under test).
        h.cpu.async_fault_recorder.borrow_mut().state_irq_pending = true;
        for _ in 0..120 {
            h.sim.tick();
        }
        let mip = h.cpu.core.iew.csr_file.borrow().csr[0].mip;
        assert!(mip & (1u64 << 11) != 0, "MEIP must be driven: mip={mip:#x}");
        assert_eq!(xreg(&h, 7), 1, "handler must take the external interrupt");
        let mcause = h.cpu.core.iew.csr_file.borrow().csr[0].mcause;
        assert_eq!(
            mcause,
            (1u64 << 63) | 11,
            "machine external interrupt cause"
        );
        // Handler acknowledgment deasserts the level and MEIP.
        let irq_clear = h.irq_clear.clone();
        h.sim.tick_with(|| irq_clear.call(()));
        for _ in 0..20 {
            h.sim.tick();
        }
        assert!(!h.cpu.async_fault_recorder.borrow().state_irq_pending);
        let mip = h.cpu.core.iew.csr_file.borrow().csr[0].mip;
        assert!(mip & (1u64 << 11) == 0, "MEIP must clear: mip={mip:#x}");
    });
}

#[test]
fn pma_store_to_rom_records_async_fault_and_irq() {
    run(|| {
        // Cachehier TB with PMA check: code in RAM executes a
        // cacheable store to ROM [0x1000,0x2000). The store-merge
        // fill carries store class, the responder faults it, and
        // PL2 records store_merge_fill + raises the IRQ level.
        let mut tb = O3CoreCachehierTb::new(CacheHierConfig {
            // Responder PMA only: translation permits, the memory
            // system faults the store merge fill asynchronously.
            mem_pma_check: true,
            pl2_mem_latency: 4,
            max_cycles: 2000,
            initial_pc: Some(0x8000_0000),
            ..Default::default()
        });
        let prog: [u32; 4] = [
            0x0000_13b7, // lui x7,1        (x7 = 0x1000 ROM)
            0x0010_0093, // addi x1,x0,1
            0x0013_b023, // sd x1,0(x7)
            0x0000_006f, // jal x0,0
        ];
        let mut bytes = Vec::new();
        for w in prog {
            bytes.extend_from_slice(&w.to_le_bytes());
        }
        tb.load_segment(0x8000_0000, &bytes, Some(64));
        for _ in 0..600 {
            tb.sim_tick();
        }
        let rec = tb.cpu.async_fault_recorder.borrow();
        assert!(
            rec.state_count.get() >= 1,
            "store to ROM must record an async fault"
        );
        assert!(rec.state_irq_pending, "recorder IRQ level must be raised");
    });
}

#[test]
fn pma_fetch_unloaded_line_faults_not_zeros() {
    run(|| {
        // Fetch from a RAM-region line no segment loaded: the
        // responder errors the fetch-class fill instead of
        // returning a zero line (which would execute as illegal
        // instructions from a fabricated line).
        let mut tb = O3CoreCachehierTb::new(CacheHierConfig {
            pma_check: true,
            pl2_mem_latency: 4,
            max_cycles: 2000,
            initial_pc: Some(0x8000_0000),
            ..Default::default()
        });
        // lui x7,0x80001; jalr x0,0(x7) -> jump to unloaded 0x8000_1000
        let prog: [u32; 2] = [0x8000_13b7, 0x0003_8067];
        let mut bytes = Vec::new();
        for w in prog {
            bytes.extend_from_slice(&w.to_le_bytes());
        }
        tb.load_segment(0x8000_0000, &bytes, Some(64));
        for _ in 0..300 {
            tb.sim_tick();
        }
        // Instruction access fault (cause 1) traps to mtvec=0 and
        // faults again; no instruction from the unloaded line
        // retires. Committed count stays at the two setup insns
        // plus trap entries do not retire instructions.
        assert!(
            tb.committed_inst_count() <= 4,
            "unloaded fetch must not execute zeros: committed={}",
            tb.committed_inst_count()
        );
    });
}
