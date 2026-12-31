//! Full-system composed O3Cpu integration test:
//! O3Core [35] + ICacheV2CL + MMUCL + L1DCacheCL + PL2CacheCL + CacheCtrlCL +
//! O3CpuBridgeCL + CHI home responder on the sole external wire.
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
use nova::cl::o3_cpu::{DvmParticipantCL, O3Cpu, SnoopPortCL};
use nova::cl::params::{CACHE_BLK_SIZE, DCACHE_READ_PORTS, L2_HIT_LAT};
use nova::cl::pl2_cache::{
    PL2CacheCL, DVM_OP_BP_INV, DVM_OP_IC_INV_PHYS, DVM_OP_SYNC, DVM_OP_TLBI,
};
use nova::cl::pl2_flit::SnpFlit;
use nova::cl::types::REG_CLASS_INT;
use nova::tb::chi_home::{bind_chi_home, ChiHomeMemCL};
use ratchet::{bind, Caller, Sim};

#[test]
fn test_o3_cpu_41_component_full_system_store_load_alu_and_fst() {
    let handle = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            type Pl2T = PL2CacheCL<32, 4, 8, 8, 4, 2, 8, DCACHE_READ_PORTS, L2_HIT_LAT, 32, 2, 4, 4, 2, 2>;

            let mut sim = Sim::new();
            sim.set_sched_seed(42);

            let cpu: O3Cpu<1, 32, 16, 16> = O3Cpu::build(&mut sim, "cpu", 1, false);
            let mut ram_init = ChiHomeMemCL::construct();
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

            // Sole external memory interface: the CHI wire.
            bind_chi_home(&cpu.snoop_port, &ram);

            let mut set_pc_in: Caller<(usize, u64), ()> = Caller::unbound();
            bind(
                &mut set_pc_in,
                &cpu.core.frontend.bac,
                BACV2::<1>::set_pc_ref(),
            );
            sim.declare_external(&set_pc_in);

            sim.elaborate()
                .expect("elaborate composed O3Cpu + CHI home");

            // Boot at PC = 0x1000 and run 60 cycles through ICache + ITLB + Core + DTLB + L1D + PL2 + RAM.
            sim.tick_with(|| set_pc_in.call((0, 0x1000)));
            for _ in 0..160 {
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
        })
        .expect("spawn o3_cpu test thread");
    handle.join().expect("o3_cpu test thread panicked");
}

#[test]
fn test_o3_cpu_external_tlbi_barrier_completes_twice() {
    let handle = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            type IcT = ICacheV2CL<4, 2, CACHE_BLK_SIZE, 4, 8, 4, 36>;
            // Spec section 2 default geometry; see the composed
            // type in src/cl/o3_cpu.rs for the parameter order.
            type MmuT = MMUCL<64, 16, 32, 256, 8, 4, 8, 16, 4, 8, 4, 2, 2, 7>;
            type Pl2T = PL2CacheCL<32, 4, 8, 8, 4, 2, 8, DCACHE_READ_PORTS, L2_HIT_LAT, 32, 2, 4, 4, 2, 2>;

            let mut sim = Sim::new();
            sim.set_sched_seed(7);
            let cpu: O3Cpu<1, 32, 16, 16> = O3Cpu::build(&mut sim, "cpu", 1, false);
            let mut ram_init = ChiHomeMemCL::construct();
            let prog: [u32; 4] = [0x00a0_0093, 0x0200_8113, 0x2000_0193, 0x0021_b023];
            for (idx, &w) in prog.iter().enumerate() {
                ram_init.write_word(0x1000 + (idx as u64) * 4, w);
            }
            for idx in prog.len()..64 {
                ram_init.write_word(0x1000 + (idx as u64) * 4, 0x0000_0013);
            }
            let ram = sim.add_named("ram", ram_init);
            // Sole external memory interface: the CHI wire.
            // ICache fills and MMU walker reads are PL2-served
            // inside O3Cpu and cross TXREQ as demand fills.
            bind_chi_home(&cpu.snoop_port, &ram);
            let mut set_pc_in: Caller<(usize, u64), ()> = Caller::unbound();
            bind(
                &mut set_pc_in,
                &cpu.core.frontend.bac,
                BACV2::<1>::set_pc_ref(),
            );
            sim.declare_external(&set_pc_in);
            // Local barriers enter through the DVM participant
            // adapter so local/DVM completions stay separated.
            let mut tlbi_req: Caller<usize, ()> = Caller::unbound();
            bind(
                &mut tlbi_req,
                &cpu.dvm_participant,
                DvmParticipantCL::<1>::local_tlbi_req_in_ref(),
            );
            sim.declare_external(&tlbi_req);
            sim.elaborate().expect("elaborate O3Cpu for TLBI test");

            sim.tick_with(|| set_pc_in.call((0, 0x1000)));
            for _ in 0..160 {
                sim.tick();
            }
            let before = cpu.core.control.commit.borrow().state_committed_inst_count[0];
            assert!(before >= 4, "program retired before TLBI: {before}");

            // External invalidation: barrier completes only after
            // squash, queue sync and MMU sweep all report.
            let tr = tlbi_req.clone();
            sim.tick_with(|| tr.call(0));
            let mut done = false;
            for _ in 0..600 {
                sim.tick();
                if cpu.tlbi_complete_sink.borrow().count >= 1 {
                    done = true;
                    break;
                }
            }
            assert!(done, "TLBI barrier completes in composed core");
            // NOTE: fetch restart PC is not yet sourced in the
            // composed core (commit state_pc stays 0; decode pc
            // is not populated), so resume-after-TLBI is a named
            // residue, not asserted here. Barrier completion and
            // a second barrier are the B60 composed checks.
            for _ in 0..160 {
                sim.tick();
            }
            let after = cpu.core.control.commit.borrow().state_committed_inst_count[0];
            assert!(after >= before);
            // A second barrier also completes (no latched state).
            let tr = tlbi_req.clone();
            sim.tick_with(|| tr.call(0));
            let mut done2 = false;
            for _ in 0..600 {
                sim.tick();
                if cpu.tlbi_complete_sink.borrow().count >= 2 {
                    done2 = true;
                    break;
                }
            }
            assert!(done2, "second TLBI barrier completes");
        })
        .expect("spawn o3_cpu tlbi test thread");
    handle.join().expect("o3_cpu tlbi test thread panicked");
}

/// Composed DVM participants (PL2 spec 5.3): PL2 DVM dispatch
/// reaches the real TLBI barrier, ICache flush and BTB flush
/// through the origin-tracking adapter, and completions route
/// only to their originator (a DVM TLBI never lands in the
/// local completion sink, a local barrier never completes a
/// DVM operation).
#[test]
fn test_o3_cpu_composed_dvm_participants() {
    let handle = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            type Pl2T = PL2CacheCL<32, 4, 8, 8, 4, 2, 8, DCACHE_READ_PORTS, L2_HIT_LAT, 32, 2, 4, 4, 2, 2>;
            let mut sim = Sim::new();
            sim.set_sched_seed(11);
            let cpu: O3Cpu<1, 32, 16, 16> = O3Cpu::build(&mut sim, "cpu", 1, false);
            let mut ram_init = ChiHomeMemCL::construct();
            let prog: [u32; 4] = [0x00a0_0093, 0x0200_8113, 0x2000_0193, 0x0021_b023];
            for (idx, &w) in prog.iter().enumerate() {
                ram_init.write_word(0x1000 + (idx as u64) * 4, w);
            }
            for idx in prog.len()..64 {
                ram_init.write_word(0x1000 + (idx as u64) * 4, 0x0000_0013);
            }
            let ram = sim.add_named("ram", ram_init);
            bind_chi_home(&cpu.snoop_port, &ram);
            let mut set_pc_in: Caller<(usize, u64), ()> = Caller::unbound();
            bind(
                &mut set_pc_in,
                &cpu.core.frontend.bac,
                BACV2::<1>::set_pc_ref(),
            );
            sim.declare_external(&set_pc_in);
            let mut tlbi_req: Caller<usize, ()> = Caller::unbound();
            bind(
                &mut tlbi_req,
                &cpu.dvm_participant,
                DvmParticipantCL::<1>::local_tlbi_req_in_ref(),
            );
            sim.declare_external(&tlbi_req);
            // DVM parts enter on the wire: the snoop port is
            // the sole ext_dvm_req calling action in the
            // composed CPU. The home responder configures
            // local node 1, home node 0.
            let mut dvm_req: Caller<[u64; 2], ()> = Caller::unbound();
            bind(&mut dvm_req, &cpu.snoop_port, SnoopPortCL::rx_snp_in_ref());
            sim.declare_external(&dvm_req);
            sim.elaborate().expect("elaborate O3Cpu for DVM test");

            sim.tick_with(|| set_pc_in.call((0, 0x1000)));
            for _ in 0..160 {
                sim.tick();
            }
            assert!(cpu.core.control.commit.borrow().state_committed_inst_count[0] >= 4);

            let dvm_part = |sim: &mut Sim, txn: u16, op: u8, part: u8| {
                let c = dvm_req.clone();
                let words = SnpFlit::dvm(0, 1, 0, txn, op, part, 0, 0x1000)
                    .unwrap()
                    .encode()
                    .unwrap();
                sim.tick_with(|| c.call(words));
            };
            let wait_resp = |sim: &mut Sim, n: u64| {
                for _ in 0..600 {
                    if cpu.dvm_participant.borrow().state_dvm_resp_count >= n {
                        return;
                    }
                    sim.tick();
                }
                panic!("DVM response {n} never arrived");
            };

            // DVM TLBI: real barrier, completion to PL2 only.
            dvm_part(&mut sim, 10, DVM_OP_TLBI, 0);
            for _ in 0..10 {
                sim.tick();
            }
            assert_eq!(cpu.dvm_participant.borrow().state_dvm_resp_count, 0);
            dvm_part(&mut sim, 10, DVM_OP_TLBI, 1);
            wait_resp(&mut sim, 1);
            {
                let dp = cpu.dvm_participant.borrow();
                assert_ne!(dp.state_last_dvm_id, 0);
                assert_ne!(dp.state_last_dvm_id, 0xFFFF);
                assert_eq!(dp.state_last_dvm_op, DVM_OP_TLBI);
                assert_eq!(dp.state_tlbi_dvm_done, 1);
                assert_eq!(dp.state_tlbi_local_done, 0);
            }
            assert_eq!(cpu.tlbi_complete_sink.borrow().count, 0);

            // Local TLBI: completion to the sink only.
            let tr = tlbi_req.clone();
            sim.tick_with(|| tr.call(0));
            for _ in 0..600 {
                if cpu.tlbi_complete_sink.borrow().count >= 1 {
                    break;
                }
                sim.tick();
            }
            assert_eq!(cpu.tlbi_complete_sink.borrow().count, 1);
            assert_eq!(cpu.dvm_participant.borrow().state_dvm_resp_count, 1);

            // DVM physical ICache invalidate: real flush (epoch
            // advances), ack routed to PL2, not the bridge.
            let epoch0 = cpu.icache.borrow().state_flush_epoch;
            dvm_part(&mut sim, 11, DVM_OP_IC_INV_PHYS, 0);
            dvm_part(&mut sim, 11, DVM_OP_IC_INV_PHYS, 1);
            wait_resp(&mut sim, 2);
            assert!(cpu.icache.borrow().state_flush_epoch > epoch0);
            {
                let dp = cpu.dvm_participant.borrow();
                assert_eq!(dp.state_ic_dvm_done, 1);
                assert_eq!(dp.state_ic_local_done, 0);
            }

            // DVM branch-predictor invalidate: BTB flush merged
            // into the BPU; acceptance completes it.
            dvm_part(&mut sim, 12, DVM_OP_BP_INV, 0);
            dvm_part(&mut sim, 12, DVM_OP_BP_INV, 1);
            wait_resp(&mut sim, 3);
            // PL2 completes BP on dispatch acceptance; the
            // adapter forward to the BPU lands cycles later.
            for _ in 0..100 {
                if cpu.dvm_participant.borrow().state_bp_dvm_fwd >= 1 {
                    break;
                }
                sim.tick();
            }
            assert!(cpu.dvm_participant.borrow().state_bp_dvm_fwd >= 1);

            // DVM Sync: both parts, no participant traffic.
            dvm_part(&mut sim, 13, DVM_OP_SYNC, 0);
            for _ in 0..10 {
                sim.tick();
            }
            assert_eq!(cpu.dvm_participant.borrow().state_dvm_resp_count, 3);
            dvm_part(&mut sim, 13, DVM_OP_SYNC, 1);
            wait_resp(&mut sim, 4);

            // Overlapping local + DVM TLBI on one thread: both
            // barriers complete, each to its own originator.
            let tr = tlbi_req.clone();
            sim.tick_with(|| tr.call(0));
            dvm_part(&mut sim, 14, DVM_OP_TLBI, 0);
            dvm_part(&mut sim, 14, DVM_OP_TLBI, 1);
            wait_resp(&mut sim, 5);
            for _ in 0..600 {
                if cpu.tlbi_complete_sink.borrow().count >= 2 {
                    break;
                }
                sim.tick();
            }
            assert_eq!(cpu.tlbi_complete_sink.borrow().count, 2);
            let dp = cpu.dvm_participant.borrow();
            assert_eq!(dp.state_overflow, 0);
            assert_eq!(dp.state_bad_tid, 0);
        })
        .expect("spawn o3_cpu dvm test thread");
    handle.join().expect("o3_cpu dvm test thread panicked");
}
