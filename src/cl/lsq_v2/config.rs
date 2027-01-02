//! LSQv2 configuration parameters, tier presets, derived widths, and Block §2.6
//! machine-checkable validation constraints.

use crate::isa::gen::isa_config;

// ---- Block §2.1 Vector geometry (VLEN pinned to single-source sail.json) ----

pub const VLEN: usize = isa_config::VLEN; // 128
pub const VLENB: usize = VLEN / 8; // 16
pub const MAX_FLOW_NUM: usize = VLEN / 8; // 16
/// RVV §7.8 data-uop envelope: `(nf + 1) * max(1, data_EMUL) <= 8` (LSQ-112/118/125).
pub const MAX_DATA_UOPS: usize = 8;
/// Maximum index-operand beats for indexed vector instructions (LSQ-112/118/125).
pub const MAX_INDEX_BEATS: usize = 64;
pub const UOP_NUM_MAX: usize = MAX_INDEX_BEATS;
pub const MIN_SEGMENT_CHUNK_SLOTS: usize = 8;
pub const MIN_COMPLETION_CREDITS_PER_THREAD: usize = 9;
pub const NS_LS_ELEM_W: usize = ceil_log2(MAX_FLOW_NUM) + 1; // 5
pub const ELEM_IDX_W: usize = ceil_log2(MAX_FLOW_NUM); // 4
pub const BANK_ADDR_W: usize = ceil_log2(64 / VLENB); // 2 at VLEN=128
pub const BYTE_PRESENT_W: usize = 64;
pub const ELEM_DATA_W: usize = 64;
pub const PA_WIDTH: usize = 50;

// ---- Block §2 / §2.3 Ports and fixed constants ----

pub const LOAD_PORTS: usize = 3;
pub const STORE_ADDR_PORTS: usize = 2;
pub const STORE_DATA_PORTS: usize = 2;
pub const LOAD_INSERT_PORTS: usize = 4;
pub const STORE_INSERT_PORTS: usize = 4;
pub const VLOAD_PORTS: usize = 1;
pub const VSTORE_ADDR_PORTS: usize = 1;
pub const VSTORE_DATA_PORTS: usize = 1;
pub const DEFERRED_FIRE_PORTS: usize = 1;
pub const FLOW_ISSUE_RATE: usize = 1;
pub const DCACHE_READ_PORTS: usize = 3;
pub const DCACHE_WRITE_PORTS: usize = 1;
pub const RESPONSE_BUFFER_DEPTH: usize = 16;
pub const NUM_FUS_MEM: usize = LOAD_PORTS + STORE_ADDR_PORTS + VLOAD_PORTS + VSTORE_ADDR_PORTS; // 7, DEV-S5b
pub const P0_SLOTS: usize = STORE_ADDR_PORTS + VSTORE_ADDR_PORTS + DEFERRED_FIRE_PORTS; // 4
pub const DEPENDENT_BROADCAST_WIDTH: usize = P0_SLOTS; // 4
pub const DTLB_PORTS: usize = LOAD_PORTS + STORE_ADDR_PORTS + VSTORE_ADDR_PORTS + 1; // 7
/// Block §2 `ROBIdxW`: not owned by the LSQ spec set; the core
/// configuration states it. It is the ROB slot-ring index
/// width, so the extended `ROBIdxW + 2` key (2-bit `rob_gen`
/// over the `rob_idx` field) is a contiguous age key:
/// consecutive ROB allocations carry consecutive keys, also
/// across the slot-ring wrap where `rob_gen` increments
/// (Block §0 age-key law, VectorLSQ §2 sibling range
/// identity `rob_idx == base + uop_idx`). A wider field
/// makes the pack sparse at the wrap and breaks that
/// identity. Every LSQ `rob_idx` compare runs
/// sign-of-subtraction at `ROB_ID_W`.
pub const ROB_IDX_W: usize = ceil_log2(crate::cl::params::ROB_ENTRIES_INTEGRATED);
pub const ROB_ID_W: u32 = (ROB_IDX_W + 2) as u32;
const _: () = assert!(
    crate::cl::params::ROB_ENTRIES_INTEGRATED.is_power_of_two(),
    "ROB slot ring must be a power of two for the extended age key"
);
pub const REISSUE_PREEMPT_BOUND: usize = 4;
pub const FREE_WIDTH: usize = 4;
pub const TLB_TXN_N: usize = 4;
pub const TLB_TXN_SLOTS: usize = 1 << TLB_TXN_N; // 16
pub const RAR_W_DELAY: usize = 1;
pub const RAW_W_DELAY: usize = 2;
pub const LRSC_RSV_SET_EXP_DEFAULT: u32 = 3; // 8 B

// ---- Block §2.2 / §2.3 Banking, walk-chunk, forwarding, pool & retry defaults (DEV3-S1) ----

pub const PSQ_BANKS: usize = 2;
pub const PSQ_DATA_READ_PORTS_PER_BANK: usize = 2;
pub const RAW_BANKS: usize = 4;
pub const RAW_BANK_PORTS: usize = 2;
pub const RAW_SETTLE_GROUP_DEPTH: usize = 8;
pub const RAR_BANKS: usize = 4;
pub const RAR_BANK_PORTS: usize = 2;
pub const SSIT_BANKS: usize = 4;
pub const SSIT_BANK_PORTS: usize = 4;
pub const LFST_BANKS: usize = 4;
pub const LFST_BANK_PORTS: usize = 4;

pub const PSQ_WALK_CHUNK: usize = 16;
pub const PSQ_CLEAN_NODES_PER_CYCLE: usize = FREE_WIDTH; // 4
pub const VSQ_WALK_CHUNK: usize = 16;
pub const VLQ_WALK_CHUNK: usize = 16;
pub const NSQ_WALK_CHUNK: usize = 16;
pub const MERGE_BUFFER_WALK_CHUNK: usize = 16;
pub const STORE_SET_WALK_CHUNK: usize = 16;

pub const FORWARD_HASH_BITS: usize = 10;
pub const FORWARD_SELECT_WIDTH: usize = 8;
pub const FAULT_RECORD_ENTRIES: usize = 32;
pub const COMPLETION_QUEUE_ENTRIES: usize = 32;
pub const DTLB_TRACKER_ENTRIES: usize = 16;
pub const SLOW_WALK_CHANNELS: usize = 1;
pub const MAX_DRAIN_DENIALS: usize = 4;
pub const MAX_DEP_RETRIES: usize = 4;
pub const ALLOC_GEN_W: usize = {
    let w = ceil_log2(P0_SLOTS + 5);
    if w > 4 { w } else { 4 }
};
pub const STORE_SET_ENABLE_DEFAULT: bool = true;

// ---- Block §2.2 StoreSet predictor constants ----

pub const SSIT_ENTRIES: usize = 1024;
pub const LFST_ENTRIES: usize = 64;
pub const SSID_W: usize = 6;
pub const STORE_SET_CLEAR_THRESHOLD: u32 = 250_000;
pub const STRICT_RESET_PERIOD: u32 = 8192;

// ---- Parity (VLEN = 128) tier capacities (Block §2.2) ----

pub const PARITY_VLQ_SIZE: usize = 120;
pub const PARITY_RAR_SIZE: usize = 96;
pub const PARITY_RAW_SIZE: usize = 56;
pub const PARITY_LRQ_SIZE: usize = 60;
pub const PARITY_VSQ_SIZE: usize = 128;
pub const PARITY_PSQ_SIZE: usize = 64;
pub const PARITY_ORB_SIZE: usize = 16;
pub const PARITY_MERGE_BUFFER_SIZE: usize = 16;
pub const PARITY_VSTD_ENTRIES: usize = 8;
pub const PARITY_NSQ_SIZE: usize = PARITY_VSQ_SIZE;

// ---- Minimal parity tier capacities (Block §2.4) ----

pub const MINIMAL_VLQ_SIZE: usize = 24;
pub const MINIMAL_RAR_SIZE: usize = 24;
pub const MINIMAL_RAW_SIZE: usize = 12;
pub const MINIMAL_LRQ_SIZE: usize = 24;
pub const MINIMAL_VSQ_SIZE: usize = 32;
pub const MINIMAL_PSQ_SIZE: usize = 16;
pub const MINIMAL_ORB_SIZE: usize = 8;
pub const MINIMAL_MERGE_BUFFER_SIZE: usize = 8;
pub const MINIMAL_VSTD_ENTRIES: usize = 8;
pub const MINIMAL_NSQ_SIZE: usize = MINIMAL_VSQ_SIZE;

/// Const `ceil(log2(n))` (`IdxW(N)` per Block §2). Returns 0 for `n <= 1`.
pub const fn ceil_log2(n: usize) -> usize {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LsqV2Tier {
    Minimal,
    Parity,
}

/// Complete LSQv2 configuration record for config-sweep validation (Block §2.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LsqV2Config {
    pub tier: LsqV2Tier,
    pub max_threads: usize,
    pub num_enabled_threads: usize,
    pub vlq_size: usize,
    pub rar_size: usize,
    pub raw_size: usize,
    pub lrq_size: usize,
    pub vsq_size: usize,
    pub psq_size: usize,
    pub orb_size: usize,
    pub merge_buffer_size: usize,
    pub vstd_entries: usize,
    pub nsq_size: usize,
    pub free_width: usize,
    pub store_insert_ports: usize,
    pub response_buffer_depth: usize,
    pub ssit_entries: usize,
    pub lfst_entries: usize,
    pub ssid_w: usize,
    pub store_set_clear_threshold: u64,
    pub strict_reset_period: u64,
    pub lrsc_rsv_set_exp: u32,
    pub psq_banks: usize,
    pub psq_data_read_ports_per_bank: usize,
    pub raw_banks: usize,
    pub raw_bank_ports: usize,
    pub raw_settle_group_depth: usize,
    pub rar_banks: usize,
    pub rar_bank_ports: usize,
    pub ssit_banks: usize,
    pub ssit_bank_ports: usize,
    pub lfst_banks: usize,
    pub lfst_bank_ports: usize,
    pub psq_walk_chunk: usize,
    pub psq_clean_nodes_per_cycle: usize,
    pub vsq_walk_chunk: usize,
    pub vlq_walk_chunk: usize,
    pub nsq_walk_chunk: usize,
    pub merge_buffer_walk_chunk: usize,
    pub store_set_walk_chunk: usize,
    pub forward_hash_bits: usize,
    pub forward_select_width: usize,
    pub fault_record_entries: usize,
    pub completion_queue_entries: usize,
    pub dtlb_tracker_entries: usize,
    pub slow_walk_channels: usize,
    pub max_drain_denials: usize,
    pub max_dep_retries: usize,
    pub store_set_enable: bool,
}

impl LsqV2Config {
    pub const fn parity(num_enabled_threads: usize) -> Self {
        Self {
            tier: LsqV2Tier::Parity,
            max_threads: num_enabled_threads,
            num_enabled_threads,
            vlq_size: PARITY_VLQ_SIZE,
            rar_size: PARITY_RAR_SIZE,
            raw_size: PARITY_RAW_SIZE,
            lrq_size: PARITY_LRQ_SIZE,
            vsq_size: PARITY_VSQ_SIZE,
            psq_size: PARITY_PSQ_SIZE,
            orb_size: PARITY_ORB_SIZE,
            merge_buffer_size: PARITY_MERGE_BUFFER_SIZE,
            vstd_entries: PARITY_VSTD_ENTRIES,
            nsq_size: PARITY_NSQ_SIZE,
            free_width: FREE_WIDTH,
            store_insert_ports: STORE_INSERT_PORTS,
            response_buffer_depth: RESPONSE_BUFFER_DEPTH,
            ssit_entries: SSIT_ENTRIES,
            lfst_entries: LFST_ENTRIES,
            ssid_w: SSID_W,
            store_set_clear_threshold: STORE_SET_CLEAR_THRESHOLD as u64,
            strict_reset_period: STRICT_RESET_PERIOD as u64,
            lrsc_rsv_set_exp: LRSC_RSV_SET_EXP_DEFAULT,
            psq_banks: PSQ_BANKS,
            psq_data_read_ports_per_bank: PSQ_DATA_READ_PORTS_PER_BANK,
            raw_banks: RAW_BANKS,
            raw_bank_ports: RAW_BANK_PORTS,
            raw_settle_group_depth: RAW_SETTLE_GROUP_DEPTH,
            rar_banks: RAR_BANKS,
            rar_bank_ports: RAR_BANK_PORTS,
            ssit_banks: SSIT_BANKS,
            ssit_bank_ports: SSIT_BANK_PORTS,
            lfst_banks: LFST_BANKS,
            lfst_bank_ports: LFST_BANK_PORTS,
            psq_walk_chunk: PSQ_WALK_CHUNK,
            psq_clean_nodes_per_cycle: PSQ_CLEAN_NODES_PER_CYCLE,
            vsq_walk_chunk: VSQ_WALK_CHUNK,
            vlq_walk_chunk: VLQ_WALK_CHUNK,
            nsq_walk_chunk: NSQ_WALK_CHUNK,
            merge_buffer_walk_chunk: MERGE_BUFFER_WALK_CHUNK,
            store_set_walk_chunk: STORE_SET_WALK_CHUNK,
            forward_hash_bits: FORWARD_HASH_BITS,
            forward_select_width: FORWARD_SELECT_WIDTH,
            fault_record_entries: FAULT_RECORD_ENTRIES,
            completion_queue_entries: COMPLETION_QUEUE_ENTRIES,
            dtlb_tracker_entries: DTLB_TRACKER_ENTRIES,
            slow_walk_channels: SLOW_WALK_CHANNELS,
            max_drain_denials: MAX_DRAIN_DENIALS,
            max_dep_retries: MAX_DEP_RETRIES,
            store_set_enable: STORE_SET_ENABLE_DEFAULT,
        }
    }

    pub const fn minimal() -> Self {
        Self {
            tier: LsqV2Tier::Minimal,
            max_threads: 1,
            num_enabled_threads: 1,
            vlq_size: MINIMAL_VLQ_SIZE,
            rar_size: MINIMAL_RAR_SIZE,
            raw_size: MINIMAL_RAW_SIZE,
            lrq_size: MINIMAL_LRQ_SIZE,
            vsq_size: MINIMAL_VSQ_SIZE,
            psq_size: MINIMAL_PSQ_SIZE,
            orb_size: MINIMAL_ORB_SIZE,
            merge_buffer_size: MINIMAL_MERGE_BUFFER_SIZE,
            vstd_entries: MINIMAL_VSTD_ENTRIES,
            nsq_size: MINIMAL_NSQ_SIZE,
            free_width: FREE_WIDTH,
            store_insert_ports: STORE_INSERT_PORTS,
            response_buffer_depth: RESPONSE_BUFFER_DEPTH,
            ssit_entries: SSIT_ENTRIES,
            lfst_entries: LFST_ENTRIES,
            ssid_w: SSID_W,
            store_set_clear_threshold: STORE_SET_CLEAR_THRESHOLD as u64,
            strict_reset_period: STRICT_RESET_PERIOD as u64,
            lrsc_rsv_set_exp: LRSC_RSV_SET_EXP_DEFAULT,
            psq_banks: PSQ_BANKS,
            psq_data_read_ports_per_bank: PSQ_DATA_READ_PORTS_PER_BANK,
            raw_banks: RAW_BANKS,
            raw_bank_ports: RAW_BANK_PORTS,
            raw_settle_group_depth: RAW_SETTLE_GROUP_DEPTH,
            rar_banks: RAR_BANKS,
            rar_bank_ports: RAR_BANK_PORTS,
            ssit_banks: SSIT_BANKS,
            ssit_bank_ports: SSIT_BANK_PORTS,
            lfst_banks: LFST_BANKS,
            lfst_bank_ports: LFST_BANK_PORTS,
            psq_walk_chunk: PSQ_WALK_CHUNK,
            psq_clean_nodes_per_cycle: PSQ_CLEAN_NODES_PER_CYCLE,
            vsq_walk_chunk: VSQ_WALK_CHUNK,
            vlq_walk_chunk: VLQ_WALK_CHUNK,
            nsq_walk_chunk: NSQ_WALK_CHUNK,
            merge_buffer_walk_chunk: MERGE_BUFFER_WALK_CHUNK,
            store_set_walk_chunk: STORE_SET_WALK_CHUNK,
            forward_hash_bits: FORWARD_HASH_BITS,
            forward_select_width: FORWARD_SELECT_WIDTH,
            fault_record_entries: FAULT_RECORD_ENTRIES,
            completion_queue_entries: COMPLETION_QUEUE_ENTRIES,
            dtlb_tracker_entries: DTLB_TRACKER_ENTRIES,
            slow_walk_channels: SLOW_WALK_CHANNELS,
            max_drain_denials: MAX_DRAIN_DENIALS,
            max_dep_retries: MAX_DEP_RETRIES,
            store_set_enable: STORE_SET_ENABLE_DEFAULT,
        }
    }

    pub const fn psq_credits(&self) -> usize {
        self.psq_size + self.orb_size
    }

    pub const fn vlq_per_thread(&self) -> usize {
        self.vlq_size / self.num_enabled_threads
    }

    pub const fn vsq_per_thread(&self) -> usize {
        self.vsq_size / self.num_enabled_threads
    }

    pub const fn lq_idx_w(&self) -> usize {
        ceil_log2(self.vlq_per_thread())
    }

    pub const fn lq_id_w(&self) -> usize {
        self.lq_idx_w() + 2
    }

    pub const fn sq_idx_w(&self) -> usize {
        ceil_log2(self.vsq_per_thread())
    }

    pub const fn vsq_id_w(&self) -> usize {
        self.sq_idx_w() + 2
    }

    pub const fn ps_idx_w(&self) -> usize {
        ceil_log2(self.psq_size)
    }

    pub const fn rar_idx_w(&self) -> usize {
        ceil_log2(self.rar_size)
    }

    pub const fn raw_idx_w(&self) -> usize {
        ceil_log2(self.raw_size)
    }

    pub const fn req_tag_idx_w(&self) -> usize {
        let vlq_pt = self.vlq_per_thread();
        let vsq_pt = self.vsq_per_thread();
        let max_pt = if vlq_pt > vsq_pt { vlq_pt } else { vsq_pt };
        ceil_log2(max_pt)
    }

    pub const fn req_tag_w(&self) -> usize {
        self.req_tag_idx_w() + 2
    }

    pub const fn tlb_hint_w(&self) -> usize {
        let lrq_w = ceil_log2(self.lrq_size);
        if lrq_w > TLB_TXN_N {
            lrq_w
        } else {
            TLB_TXN_N
        }
    }

    /// Enforce every machine-checkable validation constraint of Block §2.6.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.num_enabled_threads == 0 || !self.num_enabled_threads.is_power_of_two() {
            return Err("NumEnabledThreads must be a power of two >= 1");
        }
        if self.num_enabled_threads > self.max_threads {
            return Err("NumEnabledThreads must be <= MaxThreads");
        }
        if self.vlq_size % self.num_enabled_threads != 0 {
            return Err("VLQSize must divide evenly by NumEnabledThreads");
        }
        if self.vsq_size % self.num_enabled_threads != 0 {
            return Err("VSQSize must divide evenly by NumEnabledThreads");
        }

        let psq_credits = self.psq_credits();
        if psq_credits < MAX_FLOW_NUM {
            return Err("PSQCredits = PSQSize + ORBSize must be >= MaxFlowNum");
        }
        if psq_credits < self.num_enabled_threads * MAX_FLOW_NUM {
            return Err("PSQCredits must be >= NumEnabledThreads * MaxFlowNum");
        }
        let bundle_bound = MAX_FLOW_NUM + 2 * (self.store_insert_ports.saturating_sub(1));
        if psq_credits < bundle_bound {
            return Err("PSQCredits must be >= MaxFlowNum + 2*(StoreInsertPorts - 1)");
        }

        match self.tier {
            LsqV2Tier::Parity => {
                if self.orb_size != self.psq_size / 4 {
                    return Err("Parity/scaled tier requires ORBSize == PSQSize / 4");
                }
                if self.raw_size < MAX_FLOW_NUM || self.rar_size < MAX_FLOW_NUM {
                    return Err("Parity/scaled tier requires RARSize >= MaxFlowNum and RAWSize >= MaxFlowNum");
                }
            }
            LsqV2Tier::Minimal => {
                if self.orb_size != self.psq_size / 2 {
                    return Err("Minimal tier requires ORBSize == PSQSize / 2");
                }
            }
        }

        if self.lrq_size < MAX_FLOW_NUM {
            return Err("LRQSize must be >= MaxFlowNum");
        }
        if self.lrq_size < self.num_enabled_threads * MAX_FLOW_NUM {
            return Err("LRQSize must be >= NumEnabledThreads * MaxFlowNum");
        }
        if self.rar_size < 2 || self.raw_size < 2 {
            return Err("RARSize and RAWSize must be >= 2");
        }
        if self.free_width == 0 {
            return Err("free_width must be >= 1");
        }
        if self.merge_buffer_size < MIN_SEGMENT_CHUNK_SLOTS * self.num_enabled_threads {
            return Err("MergeBufferSize must be >= 8 * NumEnabledThreads");
        }
        if self.fault_record_entries < self.num_enabled_threads {
            return Err("FaultRecordEntries must be >= NumEnabledThreads");
        }
        if !self.completion_queue_entries.is_power_of_two()
            || self.completion_queue_entries < MIN_COMPLETION_CREDITS_PER_THREAD * self.num_enabled_threads
        {
            return Err("CompletionQueueEntries must be a power of two >= 9 * NumEnabledThreads");
        }
        if (self.psq_banks != 2 && self.psq_banks != 4) || self.psq_size % self.psq_banks != 0 {
            return Err("PsqBanks must be in {2, 4} and divide PSQSize");
        }
        if self.psq_data_read_ports_per_bank == 0 || self.psq_data_read_ports_per_bank > LOAD_PORTS {
            return Err("PsqDataReadPortsPerBank must be in 1..=LoadPorts");
        }
        if !self.raw_banks.is_power_of_two()
            || self.raw_size % self.raw_banks != 0
            || self.raw_size / self.raw_banks < 2
        {
            return Err("RawBanks must be a power of two dividing RAWSize with >= 2 entries/bank");
        }
        if self.raw_bank_ports == 0 || self.raw_bank_ports > P0_SLOTS {
            return Err("RawBankPorts must be in 1..=P0Slots");
        }
        if self.raw_settle_group_depth < P0_SLOTS + 4 {
            return Err("RawSettleGroupDepth must be >= P0Slots + 4");
        }
        if !self.rar_banks.is_power_of_two()
            || self.rar_size % self.rar_banks != 0
            || self.rar_size / self.rar_banks < 2
        {
            return Err("RarBanks must be a power of two dividing RARSize with >= 2 entries/bank");
        }
        if self.rar_bank_ports == 0 || self.rar_bank_ports > LOAD_PORTS {
            return Err("RarBankPorts must be in 1..=LoadPorts");
        }
        if !self.ssit_banks.is_power_of_two()
            || self.ssit_entries % self.ssit_banks != 0
            || self.ssit_entries / self.ssit_banks < 2
        {
            return Err("SsitBanks must be a power of two dividing SSITEntries with >= 2 rows/bank");
        }
        if self.ssit_bank_ports == 0 || self.ssit_bank_ports > LOAD_INSERT_PORTS + self.store_insert_ports {
            return Err("SsitBankPorts must be in 1..=LoadInsertPorts+StoreInsertPorts");
        }
        if !self.lfst_banks.is_power_of_two()
            || self.lfst_entries % self.lfst_banks != 0
            || self.lfst_entries / self.lfst_banks < 2
        {
            return Err("LfstBanks must be a power of two dividing LFSTEntries with >= 2 rows/bank");
        }
        if self.lfst_bank_ports == 0 || self.lfst_bank_ports > LOAD_INSERT_PORTS + self.store_insert_ports {
            return Err("LfstBankPorts must be in 1..=LoadInsertPorts+StoreInsertPorts");
        }
        if self.dtlb_tracker_entries < DTLB_PORTS {
            return Err("DtlbTrackerEntries must be >= DTLBPorts");
        }
        if self.slow_walk_channels == 0 || self.slow_walk_channels > self.dtlb_tracker_entries {
            return Err("SlowWalkChannels must be in 1..=DtlbTrackerEntries");
        }
        let sta_width = STORE_ADDR_PORTS + VSTORE_ADDR_PORTS;
        if self.psq_walk_chunk < sta_width || self.psq_walk_chunk < DCACHE_WRITE_PORTS {
            return Err("PsqWalkChunk must be >= max(STA width, DcacheWritePorts)");
        }
        if self.psq_clean_nodes_per_cycle == 0
            || self.vsq_walk_chunk == 0
            || self.vlq_walk_chunk < LOAD_INSERT_PORTS
            || self.nsq_walk_chunk < self.store_insert_ports
            || self.merge_buffer_walk_chunk == 0
            || self.store_set_walk_chunk == 0
        {
            return Err("Walk chunk and cleanup bounds must satisfy Block §2.6 floors");
        }
        if self.forward_hash_bits == 0 || self.forward_hash_bits > PA_WIDTH - 12 {
            return Err("ForwardHashBits must be in 1..=PAWidth-12");
        }
        if self.forward_select_width == 0 || self.forward_select_width > self.psq_size {
            return Err("ForwardSelectWidth must be in 1..=PSQSize");
        }
        if self.max_drain_denials == 0 || self.max_dep_retries == 0 {
            return Err("MaxDrainDenials and MaxDepRetries must be >= 1");
        }
        if self.nsq_size != self.vsq_size {
            return Err("NSQSize must equal VSQSize");
        }
        if self.lfst_entries != (1usize << self.ssid_w) {
            return Err("LFSTEntries must equal 2^SSIDW");
        }
        if !self.ssit_entries.is_power_of_two() {
            return Err("SSITEntries must be a power of two");
        }
        if self.store_set_clear_threshold >= (1u64 << 32)
            || self.strict_reset_period >= (1u64 << 32)
        {
            return Err("StoreSet periods must be < 2^32");
        }
        if self.response_buffer_depth < 1 {
            return Err("ResponseBufferDepth must be >= 1");
        }
        if !(3..=6).contains(&self.lrsc_rsv_set_exp) {
            return Err("LRSCReservationSetSizeExp must be in 3..=6");
        }
        Ok(())
    }
}
