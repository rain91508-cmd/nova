//! Full-system 41-component O3Cpu integration test:
//! O3Core [35] + ICacheV2CL + MMUCL + L1DCacheCL + PL2CacheCL + CacheCtrlCL +
//! O3CpuBridgeCL + backing SimpleRamCL.
//!
//! Runs a real RV64I program out of backing DRAM at 0x1000:
//!   0x1000: addi x1, x0, 10        -> x1 = 10
//!   0x1004: addi x2, x1, 32        -> x2 = 42  (RAW on x1)
//!   0x1008: addi x3, x0, 0x200     -> x3 = 0x200
//!   0x100c: sd   x2, 0(x3)         -> mem[0x200] = 42 (LSQ -> MMU -> L1D -> PL2 -> RAM)
//!   0x1010: ld   x4, 0(x3)         -> x4 = 42  (store-to-load / cache readback)
//!   0x1014: addi x5, x4, 100       -> x5 = 142 (RAW on load result)
//! Verifies all 6 instructions retire with exact architectural PRF values,
//! tests reset, and writes a valid .fst waveform dump.

use nova::cl::bac_v2::BACV2;
use nova::cl::icache_v2::ICacheV2CL;
use nova::cl::mmu::MMUCL;
use nova::cl::o3_cpu::O3Cpu;
use nova::cl::params::{CACHE_BLK_SIZE, DCACHE_READ_PORTS, L2_HIT_LAT};
use nova::cl::pl2_cache::PL2CacheCL;
use nova::cl::types::{
    CacheLineBytes, ICacheMemReq, ICacheMemResp, MMUADResp, MMUADWrite, MMUPL2Req, MMUPL2Resp,
    PL2MemReq, PL2MemResp, CACHE_LINE_ZERO, ICACHE_MEM_REQ_EMPTY, ICACHE_MEM_RESP_EMPTY,
    PL2_MEM_REQ_EMPTY, PL2_MEM_RESP_EMPTY, REG_CLASS_INT,
};
use ratchet::{bind, cl_component, cl_impl, Caller, PendingBatch, Sim};

const RAM_LINES: usize = 128; // 128 * 64B = 8 KiB physical backing memory (0x0000..0x2000)

#[cl_component]
struct SimpleRamCL {
    #[state(default = [CACHE_LINE_ZERO; RAM_LINES])]
    pub mem: [CacheLineBytes; RAM_LINES],

    #[state(default = [ICACHE_MEM_RESP_EMPTY; 8])]
    st_ic_resp: [ICacheMemResp; 8],
    #[state(default = 0)]
    st_ic_len: usize,

    #[state(default = [PL2_MEM_RESP_EMPTY; 8])]
    st_pl2_resp: [PL2MemResp; 8],
    #[state(default = 0)]
    st_pl2_len: usize,

    #[state(default = [MMUPL2Resp { id: 0, data: 0, fault: 0 }; 8])]
    st_mmu_resp: [MMUPL2Resp; 8],
    #[state(default = 0)]
    st_mmu_len: usize,

    #[state(default = [MMUADResp { id: 0, success: true, fault: 0 }; 8])]
    st_ad_resp: [MMUADResp; 8],
    #[state(default = 0)]
    st_ad_len: usize,

    #[pending]
    q_ic: PendingBatch<ICacheMemReq, 8>,
    #[pending]
    q_pl2: PendingBatch<PL2MemReq, 8>,
    #[pending]
    q_mmu: PendingBatch<MMUPL2Req, 8>,
    #[pending]
    q_ad: PendingBatch<MMUADWrite, 8>,

    #[caller]
    pub ic_mem_resp: Caller<ICacheMemResp, ()>,
    #[caller]
    pub pl2_mem_resp: Caller<PL2MemResp, ()>,
    #[caller]
    pub mmu_pl2_resp: Caller<MMUPL2Resp, ()>,
    #[caller]
    pub mmu_pl2_ad_resp: Caller<MMUADResp, ()>,
}

impl SimpleRamCL {
    fn construct() -> Self {
        Self::cl_new()
    }

    fn write_word(&mut self, paddr: u64, word: u32) {
        let line = ((paddr >> 6) as usize) % RAM_LINES;
        let off = (paddr & 63) as usize;
        let bytes = word.to_le_bytes();
        self.mem[line][off] = bytes[0];
        self.mem[line][off + 1] = bytes[1];
        self.mem[line][off + 2] = bytes[2];
        self.mem[line][off + 3] = bytes[3];
    }
}

#[ratchet::cl_pure]
pub mod pure {
    use nova::cl::types::CacheLineBytes;
    use ratchet::Bits;

    pub fn line_to_bits512(line: &CacheLineBytes) -> Bits<512> {
        let mut out = Bits::<512>::ZERO;
        let mut w = 0usize;
        while w < 8 {
            let b = w.wrapping_mul(8);
            let mut v = 0u64;
            let mut k = 0usize;
            while k < 8 {
                let sh = (k.wrapping_mul(8)) as u32;
                v |= (line[b.wrapping_add(k)] as u64).wrapping_shl(sh);
                k = k.wrapping_add(1);
            }
            let chunk = Bits::<512>::from_u64(v) << w.wrapping_mul(64);
            out = out | chunk;
            w = w.wrapping_add(1);
        }
        out
    }

    pub fn read_u64(line: &CacheLineBytes, off: usize) -> u64 {
        let mut v = 0u64;
        let mut k = 0usize;
        while k < 8 && off.wrapping_add(k) < 64 {
            let sh = (k.wrapping_mul(8)) as u32;
            v |= (line[off.wrapping_add(k)] as u64).wrapping_shl(sh);
            k = k.wrapping_add(1);
        }
        v
    }
}

#[cl_impl]
impl SimpleRamCL {
    #[callee]
    pub fn ic_mem_req(&mut self, req: ICacheMemReq) {
        if req.valid {
            self.q_ic.push(req);
        }
    }

    #[callee]
    pub fn pl2_mem_req(&mut self, req: PL2MemReq) {
        self.q_pl2.push(req);
    }

    #[callee]
    pub fn mmu_pl2_req(&mut self, req: MMUPL2Req) {
        self.q_mmu.push(req);
    }

    #[callee]
    pub fn mmu_pl2_ad_write(&mut self, req: MMUADWrite) {
        self.q_ad.push(req);
    }

    #[once]
    pub fn up_respond(&mut self) {
        let mut i = 0;
        while i < self.st_ic_len {
            if self.ic_mem_resp.rdy() {
                self.ic_mem_resp.call(self.st_ic_resp[i]);
            }
            i += 1;
        }
        let mut j = 0;
        while j < self.st_pl2_len {
            if self.pl2_mem_resp.rdy() {
                self.pl2_mem_resp.call(self.st_pl2_resp[j]);
            }
            j += 1;
        }
        let mut k = 0;
        while k < self.st_mmu_len {
            if self.mmu_pl2_resp.rdy() {
                self.mmu_pl2_resp.call(self.st_mmu_resp[k]);
            }
            k += 1;
        }
        let mut m = 0;
        while m < self.st_ad_len {
            if self.mmu_pl2_ad_resp.rdy() {
                self.mmu_pl2_ad_resp.call(self.st_ad_resp[m]);
            }
            m += 1;
        }
    }

    #[commit]
    pub fn commit(&mut self) {
        self.st_ic_len = 0;
        for req in self.q_ic.drain() {
            let line_idx = ((req.paddr >> 6) as usize) % RAM_LINES;
            if self.st_ic_len < 8 {
                self.st_ic_resp[self.st_ic_len] = ICacheMemResp {
                    valid: true,
                    data: pure::line_to_bits512(&self.mem[line_idx]),
                    mshr_id: req.mshr_id,
                    error: false,
                };
                self.st_ic_len = self.st_ic_len.wrapping_add(1);
            }
        }

        self.st_pl2_len = 0;
        for req in self.q_pl2.drain() {
            let line_idx = ((req.paddr >> 6) as usize) % RAM_LINES;
            if req.is_write {
                self.mem[line_idx] = req.data;
                if self.st_pl2_len < 8 {
                    self.st_pl2_resp[self.st_pl2_len] = PL2MemResp {
                        id: req.id,
                        data: CACHE_LINE_ZERO,
                        error: false,
                        exok: false,
                    };
                    self.st_pl2_len = self.st_pl2_len.wrapping_add(1);
                }
            } else if self.st_pl2_len < 8 {
                self.st_pl2_resp[self.st_pl2_len] = PL2MemResp {
                    id: req.id,
                    data: self.mem[line_idx],
                    error: false,
                    exok: false,
                };
                self.st_pl2_len = self.st_pl2_len.wrapping_add(1);
            }
        }

        self.st_mmu_len = 0;
        for req in self.q_mmu.drain() {
            let line_idx = ((req.paddr >> 6) as usize) % RAM_LINES;
            let off = (req.paddr & 63) as usize;
            if self.st_mmu_len < 8 {
                self.st_mmu_resp[self.st_mmu_len] = MMUPL2Resp {
                    id: req.id,
                    data: pure::read_u64(&self.mem[line_idx], off),
                    fault: 0,
                };
                self.st_mmu_len = self.st_mmu_len.wrapping_add(1);
            }
        }

        self.st_ad_len = 0;
        for req in self.q_ad.drain() {
            if self.st_ad_len < 8 {
                self.st_ad_resp[self.st_ad_len] = MMUADResp {
                    id: req.id,
                    success: true,
                    fault: 0,
                };
                self.st_ad_len = self.st_ad_len.wrapping_add(1);
            }
        }
    }
}

#[test]
fn test_o3_cpu_41_component_full_system_store_load_alu_and_fst() {
    let handle = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            type IcT = ICacheV2CL<4, 2, CACHE_BLK_SIZE, 4, 8, 4, 36>;
            type MmuT = MMUCL<16, 16, 16, 16, 4, 2, 8, 16>;
            type Pl2T = PL2CacheCL<32, 4, 8, 8, 4, 2, 8, DCACHE_READ_PORTS, L2_HIT_LAT, 32>;

            let mut sim = Sim::new();
            sim.set_sched_seed(42);

            let cpu: O3Cpu<1, 32, 16, 16> = O3Cpu::build(&mut sim, "cpu", 1, false);
            let mut ram_init = SimpleRamCL::construct();
            // Load 6-instruction RV64I program at 0x1000 (+ trailing NOPs so fetch doesn't fault):
            //   0x1000: addi x1, x0, 10        (0x00a0_0093)
            //   0x1004: addi x2, x1, 32        (0x0200_8113)
            //   0x1008: addi x3, x0, 0x200     (0x2000_0193)
            //   0x100c: sd   x2, 0(x3)         (0x0021_b023)
            //   0x1010: ld   x4, 0(x3)         (0x0001_b203)
            //   0x1014: addi x5, x4, 100       (0x0642_0293)
            //   0x1018..0x107c: nop (addi x0, x0, 0 = 0x0000_0013)
            let prog: [u32; 6] = [
                0x00a0_0093,
                0x0200_8113,
                0x2000_0193,
                0x0021_b023,
                0x0001_b203,
                0x0642_0293,
            ];
            for (idx, &w) in prog.iter().enumerate() {
                ram_init.write_word(0x1000 + (idx as u64) * 4, w);
            }
            for idx in prog.len()..32 {
                ram_init.write_word(0x1000 + (idx as u64) * 4, 0x0000_0013);
            }
            let ram = sim.add_named("ram", ram_init);

            // Wire CPU <-> RAM.
            bind(&mut cpu.icache.borrow_mut().mem_req, &ram, SimpleRamCL::ic_mem_req_ref());
            bind(&mut cpu.pl2.borrow_mut().pl2_mem_req, &ram, SimpleRamCL::pl2_mem_req_ref());
            {
                let mut m = cpu.mmu.borrow_mut();
                bind(&mut m.mmu_pl2_req, &ram, SimpleRamCL::mmu_pl2_req_ref());
                bind(&mut m.mmu_pl2_ad_write, &ram, SimpleRamCL::mmu_pl2_ad_write_ref());
            }
            {
                let mut r = ram.borrow_mut();
                bind(&mut r.ic_mem_resp, &cpu.icache, IcT::mem_resp_ref());
                bind(&mut r.pl2_mem_resp, &cpu.pl2, Pl2T::pl2_mem_resp_ref());
                bind(&mut r.mmu_pl2_resp, &cpu.mmu, MmuT::mmu_pl2_resp_ref());
                bind(&mut r.mmu_pl2_ad_resp, &cpu.mmu, MmuT::mmu_pl2_ad_resp_ref());
            }

            let mut set_pc_in: Caller<(usize, u64), ()> = Caller::unbound();
            bind(&mut set_pc_in, &cpu.core.frontend.bac, BACV2::<1>::set_pc_ref());
            sim.declare_external(&set_pc_in);

            sim.elaborate()
                .expect("elaborate full-system 42-component O3Cpu + SimpleRamCL");

            // Boot at PC = 0x1000 and run 60 cycles through ICache + ITLB + Core + DTLB + L1D + PL2 + RAM.
            sim.tick_with(|| set_pc_in.call((0, 0x1000)));
            for _ in 0..60 {
                sim.tick();
            }

            let committed = cpu.core.control.commit.borrow().state_committed_inst_count[0];
            assert!(
                committed >= 6,
                "expected >= 6 retired instructions, got {committed}"
            );

            let rm = cpu.core.control.rename_map.borrow();
            let prf = cpu.core.iew.prf.borrow();
            let x1 = prf.read_reg(0, rm.state_arch_map[0][REG_CLASS_INT][1]);
            let x2 = prf.read_reg(0, rm.state_arch_map[0][REG_CLASS_INT][2]);
            let x3 = prf.read_reg(0, rm.state_arch_map[0][REG_CLASS_INT][3]);
            let x4 = prf.read_reg(0, rm.state_arch_map[0][REG_CLASS_INT][4]);
            let x5 = prf.read_reg(0, rm.state_arch_map[0][REG_CLASS_INT][5]);
            drop(prf);
            drop(rm);
            assert_eq!(x1, 10, "x1 = addi x0, 10");
            assert_eq!(x2, 42, "x2 = addi x1, 32");
            assert_eq!(x3, 0x200, "x3 = addi x0, 0x200");
            assert_eq!(x4, 42, "x4 = ld 0(x3) after sd x2, 0(x3)");
            assert_eq!(x5, 142, "x5 = addi x4, 100");

            // Reset + FST trace smoke.
            let path = std::env::temp_dir().join("nova_o3_cpu_trace.fst");
            sim.trace_fst(&path).expect("trace starts");
            sim.tick_reset();
            sim.trace_finish().expect("trace finish");
            let bytes = std::fs::read(&path).expect("fst readable");
            assert!(bytes.len() > 100);
            let _ = std::fs::remove_file(&path);
            let _ = (ICACHE_MEM_REQ_EMPTY, PL2_MEM_REQ_EMPTY);
        })
        .expect("spawn o3_cpu test thread");
    handle.join().expect("o3_cpu test thread panicked");
}
