//! Composed dual+paired+trace evidence on the cachehier TB
//! (real ICache, not the bare-metal stub): hot loop capture,
//! publish, check-hit service, fence.i revocation, re-capture.
//! Trace-off dual baseline runs the same program.

use nova::cl::bpred_unit_v2::{CPRED_GSHARE, CPRED_TAGE};
use nova::tb::bare_metal_tb::build_minimal_elf;
use nova::tb::cachehier_tb::{CacheHierConfig, O3CoreCachehierTb};

const NOP: u32 = 0x0000_0013;
const FENCE_I: u32 = 0x0000_100F;

fn addi(rd: u32, rs1: u32, imm: i32) -> u32 {
    (((imm as u32) & 0xFFF) << 20) | (rs1 << 15) | (rd << 7) | 0x13
}
fn lui(rd: u32, upper20: u32) -> u32 {
    (upper20 << 12) | (rd << 7) | 0x37
}
fn sd(rs2: u32, rs1: u32, imm: i32) -> u32 {
    let u = (imm as u32) & 0xFFF;
    let hi = (u >> 5) & 0x7F;
    let lo = u & 0x1F;
    (hi << 25) | (rs2 << 20) | (rs1 << 15) | (3 << 12) | (lo << 7) | 0x23
}
fn bne(rs1: u32, rs2: u32, offset: i32) -> u32 {
    let u = offset as u32;
    let b12 = (u >> 12) & 1;
    let b11 = (u >> 11) & 1;
    let b10_5 = (u >> 5) & 0x3F;
    let b4_1 = (u >> 1) & 0xF;
    (b12 << 31) | (b10_5 << 25) | (rs2 << 20) | (rs1 << 15) | (b4_1 << 8) | (b11 << 7) | (1 << 12) | 0x63
}
fn jal(rd: u32, offset: i32) -> u32 {
    let u = offset as u32;
    let b20 = (u >> 20) & 1;
    let b10_1 = (u >> 1) & 0x3FF;
    let b11 = (u >> 11) & 1;
    let b19_12 = (u >> 12) & 0xFF;
    (b20 << 31) | (b19_12 << 12) | (b11 << 20) | (b10_1 << 21) | (rd << 7) | 0x6F
}

/// Hot loop, 2 phases of 400 iterations, fence.i between.
/// x1 = sum 1..=800 = 320400. Exit code 0 iff sum matches.
fn program() -> Vec<u8> {
    let mut p: Vec<u32> = Vec::new();
    // x1 sum=0, x2 i=0, x3 limit phase=400, x4 total=800
    p.push(addi(1, 0, 0));
    p.push(addi(2, 0, 0));
    p.push(addi(3, 0, 400));
    // loop: (index 3)
    let loop_idx = p.len();
    for k in 0..6 {
        p.push(addi(5 + k, 5 + k, 1)); // filler body x5..x10
    }
    p.push(addi(2, 2, 1)); // i += 1
    p.push(addi(1, 1, 0)); // placeholder replaced below (sum += i needs add)
    // add x1, x1, x2
    let add = (2u32 << 20) | (1u32 << 15) | (1u32 << 7) | 0x33;
    let n = p.len();
    p[n - 1] = add;
    let bne_idx = p.len();
    p.push(bne(2, 3, ((loop_idx as i32) - (bne_idx as i32)) * 4));
    // phase check: if x3 == 800 done; else fence.i, x3 = 800, loop again
    p.push(addi(4, 0, 800));
    let beq_idx = p.len();
    // beq x3, x4, done(+4 words)
    let beq = {
        let offset = 4 * 4i32;
        let u = offset as u32;
        let b12 = (u >> 12) & 1;
        let b11 = (u >> 11) & 1;
        let b10_5 = (u >> 5) & 0x3F;
        let b4_1 = (u >> 1) & 0xF;
        (b12 << 31) | (b10_5 << 25) | (4u32 << 20) | (3u32 << 15) | (b4_1 << 8) | (b11 << 7) | 0x63
    };
    let _ = beq_idx;
    p.push(beq);
    p.push(FENCE_I);
    p.push(addi(3, 0, 800));
    let jal_idx = p.len();
    p.push(jal(0, ((loop_idx as i32) - (jal_idx as i32)) * 4));
    // done: check sum 320400 = 0x4E390; lui x6,0x4E ; addi x6,x6,0x390-0x1000... use lui+addi sign adjust
    // 0x4E390 = lui 0x4E (0x4E000) + 0x390 (912)
    p.push(lui(6, 0x4E));
    p.push(addi(6, 6, 912));
    // bne x1, x6, fail(+3)
    p.push(bne(1, 6, 12));
    p.push(addi(11, 0, 0));
    p.push(jal(0, 8));
    p.push(addi(11, 0, 7));
    // exit: lui x10, 0x80001 ; sd x11, 0(x10)
    p.push(lui(10, 0x80001));
    p.push(sd(11, 10, 0));
    for _ in 0..16 {
        p.push(NOP);
    }
    let mut bytes = Vec::new();
    for w in &p {
        bytes.extend_from_slice(&w.to_le_bytes());
    }
    build_minimal_elf(0x8000_0000, &[(0x8000_0000, &bytes, bytes.len())])
}

type TraceTb = O3CoreCachehierTb<true, 5, CPRED_GSHARE, CPRED_TAGE, 2, 8, 40, 4, 2, true, 16, true, 8>;
type DualTb = O3CoreCachehierTb<true, 5, CPRED_GSHARE, CPRED_TAGE, 2, 8, 40, 4, 2, true, 16, false, 8>;

fn run_large<F: FnOnce() + Send + 'static>(f: F) {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(f)
        .expect("spawn")
        .join()
        .expect("panicked");
}

#[test]
fn composed_dual_trace_cachehier_evidence() {
    run_large(|| {
        let elf = program();
        let cfg = CacheHierConfig { max_cycles: 2_000_000, ..Default::default() };

        let mut tb = TraceTb::new_configured(cfg.clone());
        tb.load_elf_bytes(&elf).unwrap();
        let rc = tb.run_until_halt().unwrap();
        let fetch = tb.cpu.core.frontend.fetch.borrow();
        let bld = tb.cpu.core.control.trace_builder.as_ref().unwrap().borrow();
        let dir = tb.cpu.core.frontend.trace_dir.as_ref().unwrap().borrow();
        eprintln!(
            "TRACE rc={rc} cycles={} committed={} check_sent={} check_hits={} check_misses={} revokes={} \
             published={} empty_cancels={} mask_cancels={} inv_cancels={} overflow={} missed_cands={} \
             dir_lookups={} dir_installs={} dir_invs={} dir_conflicts={}",
            tb.cycles,
            tb.committed_inst_count(),
            fetch.state_perf_check_only_sent.get(),
            fetch.state_perf_check_hits.get(),
            fetch.state_perf_check_misses.get(),
            fetch.state_perf_line_ref_revokes.get(),
            bld.perf_published.get(),
            bld.perf_empty_ref_cancels.get(),
            bld.perf_mask_fail_cancels.get(),
            bld.perf_inv_cancels.get(),
            bld.perf_overflow_drops.get(),
            bld.perf_missed_demand_cands.get(),
            dir.perf_lookups.get(),
            dir.perf_installs.get(),
            dir.perf_invalidations.get(),
            dir.perf_bank_conflicts.get(),
        );
        let tct = tb.cpu.core.frontend.tct.as_ref().unwrap().borrow();
        let mut dist = [0u64; 4];
        for v in tct.confidence[0].iter() { dist[*v as usize] += 1; }
        eprintln!("TCT feedback_applied={} dropped={} trials={} conf_dist={:?}",
            tct.perf_feedback_applied.get(), tct.perf_feedback_dropped.get(), tct.perf_trials.get(), dist);
        drop(tct);
        assert_eq!(rc, 0, "trace run sum check");
        assert!(bld.perf_published.get() > 0, "capture must publish composed");
        assert!(fetch.state_perf_check_only_sent.get() > 0, "check-only must issue composed");
        assert!(fetch.state_perf_check_hits.get() > 0, "check-hit must serve composed");
        
        let trace_cycles = tb.cycles;
        let trace_committed = tb.committed_inst_count();
        drop(fetch);
        drop(bld);
        drop(dir);

        let mut base = DualTb::new_configured(cfg);
        base.load_elf_bytes(&elf).unwrap();
        let rc2 = base.run_until_halt().unwrap();
        eprintln!(
            "BASE rc={rc2} cycles={} committed={}",
            base.cycles,
            base.committed_inst_count()
        );
        assert_eq!(rc2, 0, "baseline sum check");
        assert_eq!(trace_committed, base.committed_inst_count());
        eprintln!("cycles trace={trace_cycles} base={}", base.cycles);
    });
}
