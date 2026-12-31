//! UVM-style verification of the PL2 cluster/bank/sector
//! organization (PL2 spec 2.1 physical mapping, 7.1 geometry):
//! tag/metadata storage in [cluster][bank][subbank][tag row]
//! [way] RAMs, data in one RAM per way and sector indexed
//! [cluster][bank][set in bank][way][sector], sector-granular
//! data-RAM enables for mapped/masked accesses, and full-line
//! accesses selecting every sector.
//!
//! The flat set index keeps its legacy value
//! (`index = cluster + C * (bank + K * set)`), so these tests
//! pin the mapping as a disjoint partition of the legacy sets
//! plus the enable selectivity observed through the DUT probe
//! counters (`state_sector_rd_en` / `state_sector_wr_en`).
//! Coverage bins are sampled from monitor-observed transfers
//! and probe-counter deltas only.

use nova::cl::pl2_cache::{
    bind_pl2_service_sink, pure, PL2CacheCL, PL2ServiceSinkCL, PL2_NUM_SECTORS,
    PL2_SECTOR_BYTES, PL2_SECTOR_MASK_ALL,
};
use nova::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, DcacheBankByte, L1DPL2LoadReq, L1DPL2LoadResp,
    L1DPL2StoreReq, L1DPL2StoreResp, PL2MemReq, PL2MemResp, PL2RefillPush, CACHE_LINE_ZERO,
    CBO_FLUSH, CBO_NONE, DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO, MEM_TYPE_CACHEABLE,
    PL2_MEM_REQ_EMPTY, PL2_REFILL_PUSH_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim};
use std::collections::BTreeSet;

struct Cov(BTreeSet<&'static str>);
impl Cov {
    fn hit(&mut self, bin: &'static str) {
        self.0.insert(bin);
    }
    fn close(&self, bins: &[&'static str]) {
        for b in bins {
            assert!(self.0.contains(b), "coverage bin unhit: {b}");
        }
    }
}

macro_rules! sink {
    ($name:ident, $ty:ty, $empty:expr) => {
        #[cl_component]
        #[allow(dead_code)]
        struct $name {
            #[state(default = [$empty; 64])]
            pub items: [$ty; 64],
            #[state(default = 0)]
            pub len: usize,
            #[pending]
            pub q: PendingBatch<$ty, 64>,
        }
        #[allow(dead_code)]
        impl $name {
            fn construct() -> Self {
                Self::cl_new()
            }
            fn all(&self) -> Vec<$ty> {
                let mut out = self.items[..self.len].to_vec();
                out.extend_from_slice(self.q.as_slice());
                out
            }
        }
        #[cl_impl]
        impl $name {
            #[callee]
            pub fn recv(&mut self, m: $ty) {
                self.q.push(m);
            }
            #[commit]
            pub fn commit(&mut self) {
                for m in self.q.drain() {
                    if self.len < 64 {
                        self.items[self.len] = m;
                        self.len += 1;
                    }
                }
            }
        }
    };
}

sink!(
    LoadRespSink,
    L1DPL2LoadResp,
    L1DPL2LoadResp {
        space: 0,
        tid: 0,
        idx: 0,
        is_frag1: false,
        data: 0,
        fault: 0,
        cflow_hint: 0,
        phys_addr: 0,
        size: 0,
        beat_data: DCACHE_BEAT_ZERO,
        bank_map: DCACHE_BANK_MAP_EMPTY,
        use_bank_map: false,
        exok: false
    }
);
sink!(
    StoreRespSink,
    L1DPL2StoreResp,
    L1DPL2StoreResp {
        tid: 0,
        idx: 0,
        is_frag1: false,
        fault: 0,
        exok: false
    }
);
sink!(PushSink, PL2RefillPush, PL2_REFILL_PUSH_EMPTY);
sink!(MemReqSink, PL2MemReq, PL2_MEM_REQ_EMPTY);
sink!(AckSink, CacheCtrlAck, CacheCtrlAck { tag: 0 });

fn mk_line(seed: u8) -> CacheLineBytes {
    let mut b = CACHE_LINE_ZERO;
    for i in 0..64 {
        b[i] = seed.wrapping_add(i as u8);
    }
    b
}

fn extract(line: &CacheLineBytes, off: usize, size: usize) -> u64 {
    let mut v = 0u64;
    for i in 0..size {
        v |= (line[off + i] as u64) << (8 * i);
    }
    v
}

/// One harness shape for both geometries under test; the DUT
/// type carries NUM_SETS/ASSOC and the C/K/D/U/TAG_ROWS
/// organization parameters.
macro_rules! harness {
    ($name:ident, $dut:ty) => {
        #[allow(dead_code)]
        struct $name {
            sim: Sim,
            dut: CompHandle<$dut>,
            load_resp: CompHandle<LoadRespSink>,
            push: CompHandle<PushSink>,
            mem_req: CompHandle<MemReqSink>,
            ack: CompHandle<AckSink>,
            load_in: Caller<L1DPL2LoadReq, ()>,
            store_in: Caller<L1DPL2StoreReq, ()>,
            ctrl_in: Caller<CacheCtrlCmd, ()>,
            mem_resp_in: Caller<PL2MemResp, ()>,
            next_idx: usize,
        }

        #[allow(dead_code)]
        impl $name {
            fn new() -> Self {
                let mut sim = Sim::new();
                let dut = sim.add_named("pl2", <$dut>::construct());
                let load_resp = sim.add_named("load_resp", LoadRespSink::construct());
                let store_resp = sim.add_named("store_resp", StoreRespSink::construct());
                let push = sim.add_named("push", PushSink::construct());
                let mem_req = sim.add_named("mem_req", MemReqSink::construct());
                let ack = sim.add_named("ack", AckSink::construct());
                let svc_sink = sim.add_named("svc_sink", PL2ServiceSinkCL::construct());
                bind_pl2_service_sink(&dut, &svc_sink);
                {
                    let mut d = dut.borrow_mut();
                    bind(&mut d.l1d_pl2_load_resp, &load_resp, LoadRespSink::recv_ref());
                    bind(
                        &mut d.l1d_pl2_store_resp,
                        &store_resp,
                        StoreRespSink::recv_ref(),
                    );
                    bind(&mut d.pl2_refill_push, &push, PushSink::recv_ref());
                    bind(&mut d.pl2_mem_req, &mem_req, MemReqSink::recv_ref());
                    bind(&mut d.cache_ctrl_ack, &ack, AckSink::recv_ref());
                }
                let mut load_in = Caller::unbound();
                let mut store_in = Caller::unbound();
                let mut ctrl_in = Caller::unbound();
                let mut mem_resp_in = Caller::unbound();
                bind(&mut load_in, &dut, <$dut>::l1d_pl2_load_req_ref());
                bind(&mut store_in, &dut, <$dut>::l1d_pl2_store_req_ref());
                bind(&mut ctrl_in, &dut, <$dut>::cache_ctrl_cmd_ref());
                bind(&mut mem_resp_in, &dut, <$dut>::pl2_mem_resp_ref());
                sim.declare_external(&load_in);
                sim.declare_external(&store_in);
                sim.declare_external(&ctrl_in);
                sim.declare_external(&mem_resp_in);
                sim.elaborate().expect("elaborate PL2 sector DUT");
                $name {
                    sim,
                    dut,
                    load_resp,
                    push,
                    mem_req,
                    ack,
                    load_in,
                    store_in,
                    ctrl_in,
                    mem_resp_in,
                    next_idx: 1,
                }
            }

            fn ticks(&mut self, n: usize) {
                for _ in 0..n {
                    self.sim.tick();
                }
            }

            fn rd_en(&self) -> [u64; PL2_NUM_SECTORS] {
                self.dut.borrow().state_sector_rd_en.get()
            }

            fn wr_en(&self) -> [u64; PL2_NUM_SECTORS] {
                self.dut.borrow().state_sector_wr_en.get()
            }

            /// Full-mask drain install (zero-fetch overwrite):
            /// a full-line write enabling every sector.
            fn install(&mut self, line_addr: u64, seed: u8) {
                let si = self.store_in.clone();
                let line = mk_line(seed);
                self.sim.tick_with(|| {
                    si.call(L1DPL2StoreReq {
                        space: 0,
                        phys_addr: line_addr,
                        size: 64,
                        data: 0,
                        cbo_type: CBO_NONE,
                        idx: 0,
                        is_frag1: false,
                        memory_type: MEM_TYPE_CACHEABLE,
                        line_data: line,
                        line_mask: !0u64,
                        ..L1DPL2StoreReq::default()
                    })
                });
                self.ticks(6);
            }

            /// Masked drain merge into a resident line.
            fn drain_merge(&mut self, line_addr: u64, mask: u64, seed: u8) {
                let si = self.store_in.clone();
                let line = mk_line(seed);
                self.sim.tick_with(|| {
                    si.call(L1DPL2StoreReq {
                        space: 0,
                        phys_addr: line_addr,
                        size: 64,
                        data: 0,
                        cbo_type: CBO_NONE,
                        idx: 0,
                        is_frag1: false,
                        memory_type: MEM_TYPE_CACHEABLE,
                        line_data: line,
                        line_mask: mask,
                        ..L1DPL2StoreReq::default()
                    })
                });
                self.ticks(6);
            }

            /// One load; returns its response. Fails the test
            /// if no response arrives (hit path only: callers
            /// install first, except the fill scenario).
            fn load(&mut self, req: L1DPL2LoadReq) -> L1DPL2LoadResp {
                let before = self.load_resp.borrow().all().len();
                let li = self.load_in.clone();
                self.sim.tick_with(|| li.call(req));
                for _ in 0..40 {
                    self.sim.tick();
                    let all = self.load_resp.borrow().all();
                    if all.len() > before {
                        return all[before];
                    }
                }
                panic!("no load response for {:#x}", req.phys_addr);
            }

            fn scalar_load(
                &mut self,
                addr: u64,
                size: u8,
                want_refill: bool,
            ) -> L1DPL2LoadResp {
                let idx = self.next_idx;
                self.next_idx += 1;
                self.load(L1DPL2LoadReq {
                    space: 0,
                    phys_addr: addr,
                    size,
                    idx,
                    memory_type: MEM_TYPE_CACHEABLE,
                    want_refill,
                    cflow_hint: idx,
                    bank_map: DCACHE_BANK_MAP_EMPTY,
                    use_bank_map: false,
                    ..L1DPL2LoadReq::default()
                })
            }
        }
    };
}

// Spec-scaled geometry: 64 sets = C2 x K4 x D8, U2, rows 4.
harness!(H64, PL2CacheCL<64, 2, 16, 4, 4, 4, 8, 2, 4, 32, 2, 4, 8, 2, 4>);
// Small geometry: 4 sets = C2 x K2 x D1, U1, rows 1.
harness!(H4, PL2CacheCL<4, 2, 4, 4, 4, 2, 4, 2, 4, 16, 2, 2, 1, 1, 1>);

fn delta(before: [u64; PL2_NUM_SECTORS], after: [u64; PL2_NUM_SECTORS]) -> [u64; PL2_NUM_SECTORS] {
    let mut out = [0u64; PL2_NUM_SECTORS];
    for s in 0..PL2_NUM_SECTORS {
        out[s] = after[s] - before[s];
    }
    out
}

/// Spec 2.1 mapping as a partition: over the default geometry
/// (C=2, K=4, D=256, U=2) every flat index maps to a unique
/// (cluster, bank, set) and a unique (cluster, bank, subbank,
/// tag row), the inverse reconstructs the index, and the
/// coordinates equal the spec floor/mod formulas on PA.
#[test]
fn mapping_disjointness_default_geometry() {
    let (c, k, d, u) = (2usize, 4usize, 256usize, 2usize);
    let mut seen = BTreeSet::new();
    let mut seen_tag = BTreeSet::new();
    for index in 0..c * k * d {
        let cl = pure::cluster_of(index, c);
        let bk = pure::bank_of(index, c, k);
        let set = pure::set_in_bank_of(index, c, k);
        assert!(cl < c && bk < k && set < d);
        assert!(seen.insert((cl, bk, set)), "alias at index {index}");
        assert_eq!(pure::flat_index(cl, bk, set, c, k), index);
        let sub = pure::subbank_of(index, c, k, u);
        let row = pure::tag_row_of(index, c, k, u);
        assert_eq!(sub, set % u);
        assert_eq!(row, set / u);
        assert!(seen_tag.insert((cl, bk, sub, row)), "tag alias {index}");
        // Spec formulas on a PA with this index and a tag.
        let pa = ((0x5A5u64) << 17) | ((index as u64) << 6) | 0x2C;
        let l = pa / 64;
        assert_eq!(cl as u64, l % c as u64, "cluster bit 6");
        assert_eq!(bk as u64, (l / c as u64) % k as u64, "bank bits 8:7");
        assert_eq!(
            set as u64,
            (l / (c * k) as u64) % d as u64,
            "set bits 16:9"
        );
        assert_eq!(pure::extract_index(pa, c * k * d), index);
        assert_eq!(pure::sector_of_offset((pa % 64) as usize), 2, "sector bits 5:4");
    }
    assert_eq!(seen.len(), 2048);
    assert_eq!(seen_tag.len(), 2048);
    // Sector selection helpers.
    assert_eq!(pure::sector_mask_of_byte_mask(0), 0);
    assert_eq!(pure::sector_mask_of_byte_mask(!0), PL2_SECTOR_MASK_ALL);
    assert_eq!(pure::sector_mask_of_span(20, 4), 0b0010);
    assert_eq!(pure::sector_mask_of_span(14, 4), 0b0011);
    assert_eq!(PL2_SECTOR_BYTES * PL2_NUM_SECTORS, 64);
}

/// Lines differing only in cluster/bank bits land in disjoint
/// banks: all C*K combinations at one set coexist, each load
/// returns its own data, and replacement pressure in one bank
/// does not evict another bank's line.
#[test]
fn cluster_bank_disjoint_residency() {
    let mut cov = Cov(BTreeSet::new());
    let mut h = H64::new();
    h.ticks(2);
    // Set 3 (flat index bits: set<<3 | bank<<1 | cluster),
    // tag chosen so PA = tag<<12 | index<<6 (64 sets).
    let set = 3usize;
    let mut addrs = Vec::new();
    for cl in 0..2usize {
        for bk in 0..4usize {
            let index = pure::flat_index(cl, bk, set, 2, 4);
            let pa = (0x40u64 << 12) | ((index as u64) << 6);
            let seed = 0x10 + (cl * 4 + bk) as u8 * 0x10;
            h.install(pa, seed);
            addrs.push((cl, bk, index, pa, seed));
            // Resident exactly at its coordinates.
            let d = h.dut.borrow();
            let way = (0..2)
                .find(|&w| d.peek_way_valid(index, w))
                .expect("resident way");
            assert_eq!(d.state_data[cl][bk][set][way], {
                let line = mk_line(seed);
                let mut sectors = [[0u8; PL2_SECTOR_BYTES]; PL2_NUM_SECTORS];
                for s in 0..PL2_NUM_SECTORS {
                    sectors[s].copy_from_slice(&line[s * 16..s * 16 + 16]);
                }
                sectors
            });
            cov.hit("install_each_bank");
        }
    }
    // No memory traffic: every install was a zero-fetch drain.
    assert_eq!(h.mem_req.borrow().all().len(), 0);
    for &(cl, bk, _index, pa, seed) in &addrs {
        let r = h.scalar_load(pa + 8, 8, false);
        assert_eq!(r.fault, 0);
        assert_eq!(r.data, extract(&mk_line(seed), 8, 8), "cl{cl} bk{bk}");
        cov.hit("hit_each_bank");
    }
    // Replacement pressure in (cl0,bk0,set3): two more tags
    // fill both ways and evict the original there; the other
    // banks' lines stay resident and hit.
    let index00 = pure::flat_index(0, 0, set, 2, 4);
    for t in 0..2u64 {
        let pa = ((0x50 + t) << 12) | ((index00 as u64) << 6);
        h.install(pa, 0xE0 + t as u8);
    }
    let d = h.dut.borrow();
    let orig_tag = 0x40u64; // tag = PA >> 12 for 64 sets
    assert!(
        !(0..2).any(|w| d.peek_way_valid(index00, w) && d.peek_way_tag(index00, w) == orig_tag),
        "original (0,0) line evicted by same-bank pressure"
    );
    drop(d);
    for &(cl, bk, _index, pa, seed) in &addrs[1..] {
        let r = h.scalar_load(pa + 8, 8, false);
        assert_eq!(r.data, extract(&mk_line(seed), 8, 8), "cl{cl} bk{bk} survives");
        cov.hit("other_bank_survives");
    }
    cov.close(&["install_each_bank", "hit_each_bank", "other_bank_survives"]);
}

/// Sector enable selectivity: scalar and mapped hits enable
/// only the selected sectors; a masked merge write-enables
/// only its sectors; install and refill-push full-line reads
/// enable every sector.
#[test]
fn sector_enable_selectivity() {
    let mut cov = Cov(BTreeSet::new());
    let mut h = H64::new();
    h.ticks(2);
    let pa = 0x2_0000u64;
    let seed = 0x30u8;

    // Install: full-line write, every sector enabled once.
    let wr0 = h.wr_en();
    h.install(pa, seed);
    assert_eq!(delta(wr0, h.wr_en()), [1, 1, 1, 1], "install wr_en");
    cov.hit("install_full_line_wr");

    // Scalar hit in sector 1 only.
    let rd0 = h.rd_en();
    let r = h.scalar_load(pa + 20, 4, false);
    assert_eq!(r.data, extract(&mk_line(seed), 20, 4));
    assert_eq!(delta(rd0, h.rd_en()), [0, 1, 0, 0], "scalar sector1 rd_en");
    cov.hit("scalar_one_sector");

    // Scalar hit crossing sectors 0 and 1.
    let rd0 = h.rd_en();
    let r = h.scalar_load(pa + 14, 4, false);
    assert_eq!(r.data, extract(&mk_line(seed), 14, 4));
    assert_eq!(delta(rd0, h.rd_en()), [1, 1, 0, 0], "crossing rd_en");
    cov.hit("scalar_crossing_sectors");

    // Mapped (bank-map) hit selecting sector 2 only: scalar
    // span at offset 32 and every present beat byte in
    // sector 2.
    let mut bank_map = DCACHE_BANK_MAP_EMPTY;
    for n in 0..16 {
        bank_map[n] = DcacheBankByte {
            present: true,
            bankaddr: 2,
        };
    }
    let idx = h.next_idx;
    h.next_idx += 1;
    let rd0 = h.rd_en();
    let r = h.load(L1DPL2LoadReq {
        space: 0,
        phys_addr: pa + 32,
        size: 8,
        idx,
        memory_type: MEM_TYPE_CACHEABLE,
        want_refill: false,
        cflow_hint: idx,
        bank_map,
        use_bank_map: true,
        ..L1DPL2LoadReq::default()
    });
    assert_eq!(r.data, extract(&mk_line(seed), 32, 8));
    for n in 0..16 {
        assert_eq!(r.beat_data[n], mk_line(seed)[n + 32], "beat lane {n}");
    }
    assert_eq!(delta(rd0, h.rd_en()), [0, 0, 1, 0], "mapped sector2 rd_en");
    cov.hit("mapped_one_sector");

    // Masked merge touching sector 3 only: write enables
    // select sector 3; other sectors keep resident bytes.
    let wr0 = h.wr_en();
    h.drain_merge(pa, 0xFFFFu64 << 48, 0x90);
    assert_eq!(delta(wr0, h.wr_en()), [0, 0, 0, 1], "merge wr_en");
    let index = pure::extract_index(pa, 64);
    let d = h.dut.borrow();
    let way = (0..2)
        .find(|&w| d.peek_way_valid(index, w))
        .expect("resident");
    let line = d.peek_way_line(index, way);
    assert_eq!(&line[0..48], &mk_line(seed)[0..48], "unselected sectors intact");
    assert_eq!(&line[48..64], &mk_line(0x90)[48..64], "sector 3 merged");
    drop(d);
    cov.hit("merge_one_sector");

    // Full-line read: refill push selects every sector and
    // carries the merged line.
    let rd0 = h.rd_en();
    let pushes0 = h.push.borrow().all().len();
    let r = h.scalar_load(pa + 4, 4, true);
    assert_eq!(r.data, extract(&mk_line(seed), 4, 4));
    h.ticks(4);
    assert_eq!(delta(rd0, h.rd_en()), [1, 1, 1, 1], "push full-line rd_en");
    let pushes = h.push.borrow().all();
    assert_eq!(pushes.len(), pushes0 + 1);
    assert_eq!(pushes[pushes0].line_addr, pa);
    assert_eq!(&pushes[pushes0].line_data[48..64], &mk_line(0x90)[48..64]);
    cov.hit("push_full_line");

    cov.close(&[
        "install_full_line_wr",
        "scalar_one_sector",
        "scalar_crossing_sectors",
        "mapped_one_sector",
        "merge_one_sector",
        "push_full_line",
    ]);
}

/// Full-line maintenance capture: FLUSH of a dirty line reads
/// every sector into the writeback; the writeback payload is
/// the whole line and the ack follows writeback completion.
#[test]
fn full_line_flush_writeback() {
    let mut h = H64::new();
    h.ticks(2);
    let pa = 0x3_0000u64;
    h.install(pa, 0x44);
    let rd0 = h.rd_en();
    let cc = h.ctrl_in.clone();
    h.sim.tick_with(|| {
        cc.call(CacheCtrlCmd {
            space: 0,
            op: CBO_FLUSH,
            line_addr: pa,
            tag: 0x77,
        })
    });
    h.ticks(6);
    assert_eq!(delta(rd0, h.rd_en()), [1, 1, 1, 1], "flush full-line rd_en");
    let reqs = h.mem_req.borrow().all();
    assert_eq!(reqs.len(), 1);
    assert!(reqs[0].is_write);
    assert_eq!(reqs[0].paddr, pa);
    assert_eq!(reqs[0].data, mk_line(0x44));
    assert_eq!(h.ack.borrow().all().len(), 0, "ack waits for WB");
    let mr = h.mem_resp_in.clone();
    let id = reqs[0].id;
    h.sim.tick_with(|| {
        mr.call(PL2MemResp {
            id,
            data: CACHE_LINE_ZERO,
            error: false,
            exok: false,
        })
    });
    h.ticks(4);
    let acks = h.ack.borrow().all();
    assert_eq!(acks.len(), 1);
    assert_eq!(acks[0].tag, 0x77);
}

/// Small geometry still works: 4 sets as C2 x K2 x D1 x U1,
/// install/hit/sector-select and bank disjointness at D=1.
#[test]
fn small_geometry_sector_ops() {
    let mut h = H4::new();
    h.ticks(2);
    // index = cluster + 2*bank (D=1): four banks/clusters.
    for cl in 0..2usize {
        for bk in 0..2usize {
            let index = pure::flat_index(cl, bk, 0, 2, 2);
            let pa = (0x20u64 << 8) | ((index as u64) << 6);
            let seed = 0x60 + index as u8 * 0x10;
            let wr0 = h.wr_en();
            h.install(pa, seed);
            assert_eq!(delta(wr0, h.wr_en()), [1, 1, 1, 1]);
            let rd0 = h.rd_en();
            let r = h.scalar_load(pa + 40, 8, false);
            assert_eq!(r.data, extract(&mk_line(seed), 40, 8), "cl{cl} bk{bk}");
            assert_eq!(delta(rd0, h.rd_en()), [0, 0, 1, 0], "sector2 only");
        }
    }
    assert_eq!(h.mem_req.borrow().all().len(), 0);
}

/// Invalid organization geometry is refused at construct,
/// never silently remapped.
#[test]
#[should_panic(expected = "must equal NUM_CLUSTERS*NUM_BANKS*SETS_PER_BANK")]
fn config_rejects_sets_not_cluster_bank_product() {
    // 64 sets but C2 x K4 x D4 = 32.
    let _ = PL2CacheCL::<64, 2, 16, 4, 4, 4, 8, 2, 4, 32, 2, 4, 4, 2, 2>::construct();
}

#[test]
#[should_panic(expected = "must equal NUM_SUBBANKS*TAG_ROWS")]
fn config_rejects_subbank_rows_mismatch() {
    // D=8 but U2 x rows2 = 4.
    let _ = PL2CacheCL::<64, 2, 16, 4, 4, 4, 8, 2, 4, 32, 2, 4, 8, 2, 2>::construct();
}

#[test]
#[should_panic(expected = "geometry factors must be pow2")]
fn config_rejects_non_pow2_banks() {
    let _ = PL2CacheCL::<128, 2, 16, 4, 4, 4, 8, 2, 4, 32, 2, 3, 16, 2, 8>::construct();
}
