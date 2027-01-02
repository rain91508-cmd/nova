//! LSQv2 shared types, `memoryType` encoding & PMA+PBMT classifier (Block §5),
//! extended ring age-key predicates (Block §0), `ReqTag` bit-field encoding,
//! direct data TLB lane types (MMU spec sections 3.1 and 3.2), and
//! `bank_map` cflow beat primitives (Block §0, §2.1).

use crate::cl::lsq_v2::config::VLENB;
use crate::cl::types::{FaultInfo, FAULT_NONE, MEM_TYPE_CACHEABLE};
use ratchet::ClTrace;

// ---- Block §5.1 memoryType encoding (3 bits, 5 valid values) ----

pub const MEM_TYPE_MEMORY_PBMT_NC: u8 = 0b001; // 1 (matches types::MEM_TYPE_NC)
pub const MEM_TYPE_MEMORY_PBMT_IO: u8 = 0b010; // 2 (matches types::MEM_TYPE_IO)
pub const MEM_TYPE_DEVICE_PBMT_NC: u8 = 0b101; // 5
pub const MEM_TYPE_DEVICE_IO: u8 = 0b111; // 7

// Svpbmt PTE.PBMT values (Block §5.2; 0b11 is reserved and faults before classify()).
pub const PBMT_PMA: u8 = 0b00;
pub const PBMT_NC: u8 = 0b01;
pub const PBMT_IO: u8 = 0b10;

/// One PMA region descriptor (Block §2.5). `size == 0` with `base == 0` covers
/// the entire 64-bit physical address space (default all-cacheable table).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PmaRegion {
    pub valid: bool,
    pub base: u64,
    pub size: u64,
    pub is_device_region: bool,
    pub cacheable: bool,
}

pub const PMA_REGION_EMPTY: PmaRegion = PmaRegion {
    valid: false,
    base: 0,
    size: 0,
    is_device_region: false,
    cacheable: false,
};

pub const MAX_PMA_REGIONS: usize = 16;

/// Fixed-capacity ordered PMA region table (last match wins, Block §2.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PmaTable {
    pub regions: [PmaRegion; MAX_PMA_REGIONS],
    pub len: usize,
}

impl Default for PmaTable {
    fn default() -> Self {
        Self::default_all_cacheable()
    }
}

impl PmaTable {
    /// Default table: one region covering all physical memory as cacheable Memory.
    pub const fn default_all_cacheable() -> Self {
        let mut regions = [PMA_REGION_EMPTY; MAX_PMA_REGIONS];
        regions[0] = PmaRegion {
            valid: true,
            base: 0,
            size: 0, // 0 means full 64-bit address space
            is_device_region: false,
            cacheable: true,
        };
        Self { regions, len: 1 }
    }

    pub const fn empty() -> Self {
        Self {
            regions: [PMA_REGION_EMPTY; MAX_PMA_REGIONS],
            len: 0,
        }
    }

    pub fn from_slice(src: &[PmaRegion]) -> Self {
        assert!(
            src.len() <= MAX_PMA_REGIONS,
            "PmaTable overflow: {} > {}",
            src.len(),
            MAX_PMA_REGIONS
        );
        let mut t = Self::empty();
        let mut i = 0;
        while i < src.len() {
            // Construction refusals (Block section 2.5): an
            // empty range covers nothing and names no region;
            // base + size past the address space wraps the
            // match test. The full-space form base 0, size 0
            // is the one legal zero size. Overlap stays legal:
            // the last match wins. No alignment rule stands
            // in the spec, so none refuses here.
            let r = src[i];
            assert!(
                r.size != 0 || r.base == 0,
                "PmaTable: empty PMA region, size 0 at base {:#x}",
                r.base
            );
            assert!(
                r.base.checked_add(r.size).is_some(),
                "PmaTable: PMA region base {:#x} + size {:#x} overflows",
                r.base,
                r.size
            );
            assert!(
                (r.base & 0xFFF) == 0 && (r.size & 0xFFF) == 0,
                "PmaTable: PMA region must be 4 KB page-aligned (base {:#x}, size {:#x})",
                r.base,
                r.size
            );
            t.regions[i] = src[i];
            t.regions[i].valid = true;
            i += 1;
        }
        t.len = src.len();
        t
    }
}

/// Default table as a constant: Ratchet state defaults
/// take value construction, not a call.
pub const PMA_TABLE_DEFAULT: PmaTable = PmaTable::default_all_cacheable();

impl PmaTable {
    /// Platform table (Block section 2.5): the composed
    /// core injects this table at construction. The region
    /// list is the Sail platform map, single source
    /// `config/nova_rv64.sail.json` (`memory.regions`):
    /// `is_device_region` transcribes `mem_type`
    /// `IOMemory`, `cacheable` transcribes the Sail
    /// `cacheable` attribute.
    ///
    /// Order is last-match-wins, so the full-space entry
    /// stands first. It is the coverage tail: an address
    /// outside each platform region classifies cacheable
    /// Memory, the composed behaviour before this table
    /// existed. A device tail would make each stray
    /// address side-effecting and commit-gated. The
    /// access-check map (`pma_check_en`, MMU spec
    /// section 2) still faults outside the platform
    /// regions when a testbench enables it, so the tail
    /// grants no access by itself.
    pub const fn platform() -> Self {
        let mut regions = [PMA_REGION_EMPTY; MAX_PMA_REGIONS];
        // Coverage tail: all physical memory, cacheable
        // Memory. Later entries override it.
        regions[0] = PmaRegion {
            valid: true,
            base: 0,
            size: 0, // 0 means full 64-bit address space
            is_device_region: false,
            cacheable: true,
        };
        // Device tree: 0x1000 + 4 KiB, IOMemory, read-only,
        // cacheable in the Sail map. The device arm of
        // classify() ignores `cacheable`, so the range
        // classifies deviceIo (7).
        regions[1] = PmaRegion {
            valid: true,
            base: 0x1000,
            size: 0x1000,
            is_device_region: true,
            cacheable: true,
        };
        // MMIO: 0x0200_0000 + 256 MiB, IOMemory,
        // non-cacheable. The range holds the CLINT at
        // 0x0200_0000 and the interrupt generator at
        // 0x0c00_0000. It classifies deviceIo (7).
        regions[2] = PmaRegion {
            valid: true,
            base: 0x0200_0000,
            size: 0x1000_0000,
            is_device_region: true,
            cacheable: false,
        };
        // Main memory: 0x8000_0000 + 2 GiB, MainMemory,
        // cacheable and executable. It classifies
        // cacheable Memory (0). The entry is explicit
        // although the tail agrees today: a tail change
        // must not move main memory with it.
        regions[3] = PmaRegion {
            valid: true,
            base: 0x8000_0000,
            size: 0x8000_0000,
            is_device_region: false,
            cacheable: true,
        };
        Self { regions, len: 4 }
    }
}

/// Platform table as a constant, for composed injection.
pub const PMA_TABLE_PLATFORM: PmaTable = PmaTable::platform();

/// Data TLB translation command class (Block §3.1, MMU spec section 3.1).
pub const CMD_LD: u8 = 0;
pub const CMD_ST: u8 = 1;
pub const CMD_ATOM_W: u8 = 2;
pub const CMD_CBO_M: u8 = 3;
pub const CMD_LD_X: u8 = 4;

/// Violation kinds on `violation_signal` (Block §3.2, Parent §0).
pub const VIOL_RAW_NUKE: u8 = 0;
pub const VIOL_RAR_FLUSH_AFTER: u8 = 1;
pub const VIOL_BREAKER: u8 = 2;

/// Vector addressing modes (Block §3.5(a)).
pub const VEC_MODE_UNIT_STRIDE: u8 = 0;
pub const VEC_MODE_UNIT_STRIDE_WHOLE: u8 = 1;
pub const VEC_MODE_STRIDED: u8 = 2;
pub const VEC_MODE_INDEXED: u8 = 3;
pub const VEC_MODE_SEGMENT: u8 = 4;
pub const VEC_MODE_SEGMENT_STRIDED: u8 = 5;
pub const VEC_MODE_SEGMENT_INDEXED: u8 = 6;

/// Async fault record types (Block §3.8).
pub const ASYNC_FAULT_STORE_WRITEBACK: u8 = 0;
pub const ASYNC_FAULT_STORE_MERGE_FILL: u8 = 1;
pub const ASYNC_FAULT_NC_STORE_COMP: u8 = 2;
pub const ASYNC_FAULT_NC_LR_UNSUPPORTED: u8 = 3;
pub const ASYNC_FAULT_DEVICE_LOAD: u8 = 4;

/// Per-uop record identity key `uop_id := (entry_id, uop_idx)` (Block §0).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct UopId {
    pub entry_id: u32,
    pub uop_idx: u8,
}

/// Per-byte bank-address mapping for one D-Cache bank in a cflow beat (Block §0).
/// Line offset of bank `n` is `n + VLENB * bankaddr`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct BankByteEntry {
    pub present: bool,
    pub bankaddr: u8,
}

pub const BANK_BYTE_EMPTY: BankByteEntry = BankByteEntry {
    present: false,
    bankaddr: 0,
};

/// One `VLENB`-wide cflow beat + per-byte `bank_map` (Block §0, §2.1, §3.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct CflowBeat {
    pub data: [u8; VLENB],
    pub bank_map: [BankByteEntry; VLENB],
}

pub const CFLOW_BEAT_EMPTY: CflowBeat = CflowBeat {
    data: [0; VLENB],
    bank_map: [BANK_BYTE_EMPTY; VLENB],
};

impl Default for CflowBeat {
    fn default() -> Self {
        CFLOW_BEAT_EMPTY
    }
}

/// Decoded `ReqTag` fields: `[is_sq:1][is_frag1:1][idx:N]`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct DecodedReqTag {
    pub is_sq: bool,
    pub is_frag1: bool,
    pub idx: usize,
}

/// Vector uop dispatch hand-off payload (Block §3.5(a)).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct VecLsqUop {
    pub isvec: bool,
    pub ns_ls_elem: u8,
    pub vl: u16,
    pub vstart: u16,
    pub sew: u8,
    pub lmul_x8: u8, // 1=1/8, 2=1/4, 4=1/2, 8=1, 16=2, 32=4, 64=8
    pub eew: u8,
    pub idx_eew: u8,
    pub nf: u8,
    pub uop_idx: u8,
    pub field_idx: u8,
    pub chunk_idx: u8,
    pub vec_mode: u8,
    pub ordered: bool,
    pub vma: bool,
    pub vta: bool,
    pub fof: bool,
    pub sext: bool,
    pub entry_id: u32,
    pub dest_vec_reg: usize,
}

pub const VEC_LSQ_UOP_EMPTY: VecLsqUop = VecLsqUop {
    isvec: false,
    ns_ls_elem: 0,
    vl: 0,
    vstart: 0,
    sew: 0,
    lmul_x8: 8,
    eew: 0,
    idx_eew: 0,
    nf: 0,
    uop_idx: 0,
    field_idx: 0,
    chunk_idx: 0,
    vec_mode: 0,
    ordered: false,
    vma: false,
    vta: false,
    fof: false,
    sext: false,
    entry_id: 0,
    dest_vec_reg: 0,
};

/// One direct data TLB lane request from a dedicated lane to the MMU
/// (MMU spec section 3.1). No era field rides this form; the
/// core bridge adds epoch and context when it presents the
/// request to the MMU. `is_sq` names the requester side for
/// result attribution at the parent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct DtlbTranslateReq {
    pub tag: usize,
    pub vaddr: u64,
    pub tid: usize,
    pub cmd: u8,
    pub tlb_hint: u32,
    pub force_virt: bool,
    pub is_sq: bool,
}

pub const DTLB_TRANSLATE_REQ_EMPTY: DtlbTranslateReq = DtlbTranslateReq {
    tag: 0,
    vaddr: 0,
    tid: 0,
    cmd: CMD_LD,
    tlb_hint: 0,
    force_virt: false,
    is_sq: false,
};

/// One direct data TLB lane result from the MMU to the parent
/// (MMU spec section 3.2). Every accepted request gets exactly
/// one result, or no result after an epoch kill. There is no
/// miss arm: a miss answers after the walk, and the tracker entry holds
/// outstanding meanwhile. `l1_hit` names the data TLB as the
/// answer source. `memory_type` is the MMU classification.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct DtlbTranslateResult {
    pub tag: usize,
    pub paddr: u64,
    pub fault: FaultInfo,
    pub l1_hit: bool,
    pub l1_data: u64,
    pub memory_type: u8,
    pub tlb_hint: u32,
    pub is_sq: bool,
    /// Translate Nack (StoreUnit section 3.8): a TLB miss
    /// answer; the STA pass lands as a Nacked PSQ entry and
    /// PSQ entry-driven retry owns re-translation. The
    /// composed MMU answers walks in-result and never sets
    /// this; the LSQ seam is the spec form.
    pub nack: bool,
}

pub const DTLB_TRANSLATE_RESULT_EMPTY: DtlbTranslateResult = DtlbTranslateResult {
    tag: 0,
    paddr: 0,
    fault: FAULT_NONE,
    l1_hit: false,
    l1_data: 0,
    memory_type: MEM_TYPE_CACHEABLE,
    tlb_hint: 0,
    is_sq: false,
    nack: false,
};

/// Pure helper functions callable from Ratchet `#[once]` / `#[commit]` / `#[callee]` bodies.
#[ratchet::cl_pure]
pub mod pure {
    use super::{
        BankByteEntry, DecodedReqTag, PmaRegion, PmaTable, MEM_TYPE_DEVICE_IO,
        MEM_TYPE_DEVICE_PBMT_NC, MEM_TYPE_MEMORY_PBMT_IO, MEM_TYPE_MEMORY_PBMT_NC, PBMT_IO,
        PBMT_NC, PBMT_PMA,
    };
    use crate::cl::lsq_v2::config::VLENB;
    use crate::cl::types::MEM_TYPE_CACHEABLE;
    
    /// Assert `code` is one of the five valid 3-bit `memoryType` encodings (Block §5.1).
    pub fn assert_valid_mem_type(code: u8) {
        assert!(
            code == MEM_TYPE_CACHEABLE
                || code == MEM_TYPE_MEMORY_PBMT_NC
                || code == MEM_TYPE_MEMORY_PBMT_IO
                || code == MEM_TYPE_DEVICE_PBMT_NC
                || code == MEM_TYPE_DEVICE_IO,
            "LSQv2: reserved memoryType code"
        );
    }

    pub fn is_device_region(code: u8) -> bool {
        assert_valid_mem_type(code);
        (code & 0b100) != 0
    }

    pub fn is_mmio(code: u8) -> bool {
        assert_valid_mem_type(code);
        (code & 0b010) != 0
    }

    pub fn is_pbmt_nc(code: u8) -> bool {
        assert_valid_mem_type(code);
        ((code & 0b001) != 0) && ((code & 0b010) == 0)
    }

    pub fn is_cacheable(code: u8) -> bool {
        assert_valid_mem_type(code);
        code == MEM_TYPE_CACHEABLE
    }

    fn pma_matches(r: PmaRegion, paddr: u64) -> bool {
        if !r.valid {
            return false;
        }
        if r.base == 0 && r.size == 0 {
            return true;
        }
        if paddr < r.base {
            return false;
        }
        let off = paddr.wrapping_sub(r.base);
        off < r.size
    }

    /// Block §5.2 PMA + PBMT classifier. Last matching PMA region wins; panics
    /// on unmatched address (test defect, Block §2.5) or reserved PBMT=11.
    pub fn classify_mem_type(table: &PmaTable, paddr: u64, pbmt: u8) -> u8 {
        assert!(
            pbmt == PBMT_PMA || pbmt == PBMT_NC || pbmt == PBMT_IO,
            "LSQv2 classify_mem_type: reserved PBMT=11 must fault before classify()"
        );
        let mut found = false;
        let mut matched = PmaRegion {
            valid: false,
            base: 0,
            size: 0,
            is_device_region: false,
            cacheable: false,
        };
        let mut i = 0;
        while i < table.len {
            let r = table.regions[i];
            if pma_matches(r, paddr) {
                found = true;
                matched = r;
            }
            i += 1;
        }
        assert!(found, "LSQv2 classify_mem_type: unmatched paddr in PMA_REGIONS");

        if pbmt == PBMT_NC {
            if matched.is_device_region {
                MEM_TYPE_DEVICE_PBMT_NC
            } else {
                MEM_TYPE_MEMORY_PBMT_NC
            }
        } else if pbmt == PBMT_IO {
            if matched.is_device_region {
                MEM_TYPE_DEVICE_IO
            } else {
                MEM_TYPE_MEMORY_PBMT_IO
            }
        } else if matched.is_device_region {
            MEM_TYPE_DEVICE_IO
        } else if matched.cacheable {
            MEM_TYPE_CACHEABLE
        } else {
            MEM_TYPE_MEMORY_PBMT_IO
        }
    }

    /// Pure `ceil(log2(n))` callable from CL bodies (`IdxW(N)` per Block §2).
    pub fn ceil_log2(n: usize) -> usize {
        if n <= 1 {
            0
        } else {
            let mut v = n - 1;
            let mut bits = 0;
            while v > 0 {
                v >>= 1;
                bits += 1;
            }
            bits
        }
    }

    // ---- Extended ring age-key predicates (Block §0, §2) ----

    /// Project a monotone allocation counter to an `m`-bit ring age key.
    pub fn age_key(counter: u64, width: u32) -> u32 {
        assert!(width >= 2 && width <= 30, "age_key width out of range");
        let mask = 1u64.wrapping_shl(width).wrapping_sub(1);
        (counter & mask) as u32
    }

    /// Reconstruct the absolute queue position of an age
    /// key against the enqueue tip: the youngest position
    /// at or below the tip carrying `key`. A key naming a
    /// future (not yet allocated) entry reconstructs to
    /// an old, freed position.
    pub fn pos_for_age_key(tip: u64, key: u32, width: u32) -> u64 {
        let mask = 1u64.wrapping_shl(width).wrapping_sub(1);
        let delta = (age_key(tip, width) as u64).wrapping_sub(key as u64) & mask;
        tip.wrapping_sub(delta)
    }

    /// True iff `a` is strictly older than `b` in the `width`-bit ring space.
    /// Block §0 sign-of-subtraction form, the only permitted
    /// comparison: `MSB((a - b) mod 2^width) == 1`. Exact while
    /// live keys span less than `2^(width-1)`; the liveness
    /// gate (never compare a stale target) is the caller's.
    pub fn is_before(a: u32, b: u32, width: u32) -> bool {
        assert!(width >= 2 && width <= 30, "is_before width out of range");
        let mask = 1u32.wrapping_shl(width).wrapping_sub(1);
        let half = 1u32.wrapping_shl(width - 1);
        (a.wrapping_sub(b) & mask) >= half
    }

    /// True iff `a` is strictly younger than `b` in the `width`-bit ring space.
    pub fn is_after(a: u32, b: u32, width: u32) -> bool {
        is_before(b, a, width)
    }

    /// True iff `a` is equal to or younger than `b` in the `width`-bit ring space.
    pub fn is_not_before(a: u32, b: u32, width: u32) -> bool {
        !is_before(a, b, width)
    }

    // ---- ReqTag bit-field encode/decode ----

    pub fn encode_req_tag(is_sq: bool, is_frag1: bool, idx: usize, idx_w: usize) -> usize {
        let mask = 1usize.wrapping_shl(idx_w as u32).wrapping_sub(1);
        assert!(idx <= mask, "encode_req_tag: idx exceeds idx_w");
        let sq_bit = if is_sq { 1usize.wrapping_shl((idx_w + 1) as u32) } else { 0 };
        let f1_bit = if is_frag1 { 1usize.wrapping_shl(idx_w as u32) } else { 0 };
        sq_bit | f1_bit | (idx & mask)
    }

    pub fn decode_req_tag(tag: usize, idx_w: usize) -> DecodedReqTag {
        let mask = 1usize.wrapping_shl(idx_w as u32).wrapping_sub(1);
        DecodedReqTag {
            is_sq: (tag.wrapping_shr((idx_w + 1) as u32) & 1) != 0,
            is_frag1: (tag.wrapping_shr(idx_w as u32) & 1) != 0,
            idx: tag & mask,
        }
    }

    // ---- bank_map <-> 64-bit BytePresentW expansion (Block §0, §2.1) ----

    /// Expand a cflow's `bank_map` into the 64-bit line byte-present bitmap.
    /// Line offset for bank `n` is `n + VLENB * bankaddr[n]`.
    pub fn expand_bank_map_to_line_mask(bank_map: &[BankByteEntry; VLENB]) -> u64 {
        let mut mask = 0u64;
        let mut n = 0usize;
        while n < VLENB {
            if bank_map[n].present {
                let off = n + VLENB * (bank_map[n].bankaddr as usize);
                assert!(off < 64, "bank_map line offset out of 64B cache line");
                mask |= 1u64.wrapping_shl(off as u32);
            }
            n += 1;
        }
        mask
    }
}
