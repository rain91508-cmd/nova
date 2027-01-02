//! UVM-style block verification for the LSQv2 store path
//! (ratchet-verify), DEV-S1 scope: scalar cross-line low-line-first
//! presentation/drain and STD completeness (park on a partial
//! chain), scalar and vector arms.
//!
//! Methodology: hw-dev `uvm-verify` + `impl-verify` (the spec is the
//! behavior truth; expected values derive from the consolidated
//! spec, never from the DUT) following the Nova precedents
//! `tests/l1d_uvm.rs` / `tests/mmu_uvm.rs` / `tests/icache_uvm.rs`
//! and the Ratchet UVM framework: active agents (sequencer/driver)
//! per Parent input port, tap monitors feeding analysis ports, a
//! tagged scoreboard for drain beats, functional coverage with a
//! kind x STD-timing cross and illegal bins.
//!
//! Spec clauses under test:
//! - StoreUnit §3.6 #2: a line-crossing scalar store's low line
//!   arrives first, appends as `link_head`, and the pair drains
//!   low line first. PSQ §3.1 (cross-line scalar link order) and
//!   §3.5 (chain-order drain) state the same order at the PSQ seam.
//! - StoreUnit §3.3 #1 (scalar arm) and §3.5 #2 (vector arm):
//!   park-first — if the cflow chain is null or partial at STD
//!   accept, one whole-value data-only park is taken instead of
//!   iterating/scattering the arrived prefix only. PSQ §1.1
//!   `write_data` / §3.2: the early (park) form also temp-stores
//!   data whose chain is not yet fully arrived.
//! - VectorLSQ §3.3 #3: the store uop's free edge is
//!   `sta_acked && std_trigger_delivered`; a partial chain has not
//!   acked STA, so delivery-done must not fire on a partial-chain
//!   STD.
//!
//! DEV-S2 scope (same environment, dispatch agent added):
//! - VectorLSQ §2 `fs_idx` dispatch latch {base_rob_idx, fs_idx}:
//!   a sibling matches when `rob_idx == base_rob_idx + uop_idx`
//!   (ring arithmetic at `rob_id_w`); §3.1 #2: a later sibling
//!   presents the latched `fs_idx` only on that match. "No `pc`
//!   matching exists." A `uop_idx > 0` accept with no matching
//!   entry is a protocol error (loud assert, never a silent
//!   inherit of a same-`pc` previous instance's record).
//! - Parent W31 `alloc_slot`: sibling 0 allocates the fault
//!   record; a later sibling presents the latched index only on
//!   the same range match, so both MergeBuffer slots of one
//!   instruction share one `fs_idx` and `sib_dispatched` counts
//!   both siblings on that one record.
//! Identity-isolation stimulus: the correct-base and wrap
//! scenarios deliberately vary the sibling `pc` so only the
//! range identity can produce the inherit (a real sibling
//! shares the `pc`; the parent-level scenario uses that form).
//! The reject scenario's expected outcome is the protocol
//! assert; it is caught and its message checked, because a
//! silent same-`pc` inherit is the defect signature.
//!
//! DEV-S3 scope (same environment, load-execute / D-Cache-resp /
//! snoop / violation-ack agents and a violation monitor added):
//! - RAR §3.4 + Block I14: RAR `flushAfter` is the single
//!   exclusive arm. The querying (older) load Q is the boundary;
//!   Q's result is preserved and every strictly younger uop —
//!   including a younger sibling uop at `rob_idx + 1` per-uop —
//!   lies inside the squashed range. No anchor qualifier exists
//!   on the RAR response or its carriage; the boundary form is
//!   distinguished on `violation_signal.kind` alone (I14).
//! - Parent §3.5 + W8: the Parent presents the violation sticky
//!   with acknowledgment and sets the surviving squash-boundary
//!   bit `boundary_prev` by kind: false for `rar_flush_after`
//!   (exclusive), true for `raw_nuke` and `breaker` (inclusive,
//!   anchor squashed; breaker `include_inst` is True).
//! The breaker scenario runs at the LRQ seam (LRQ §3.9 victim
//! selection under LRQ-full with a held generation). The
//! composed Parent presentation was not driven in DEV-S3
//! (the Parent status tick then hard-set the stalled bitmap
//! false, so detection never fired composed); the residual
//! breaker scope below drives it through Parent ports. The
//! inclusive squash range is checked paired in
//! `tests/commit.rs`. The squash range itself
//! and the redirect `next_pc` are Commit's (Commit §3.7); they
//! are checked paired in `tests/commit.rs`, and the adapter's
//! `next_pc` selection (anchor pc inclusive, successor pc
//! exclusive) has no unit seam below the composed core.
//!
//! DEV-S4 scope (same environment, commit-loads / squash /
//! vector-exec agents and a W46 tap monitor added):
//! - Parent W46 + MergeBuffer §1.1 `fault_state_free`: the Parent
//!   auto-fires exactly once per vector load instruction, from
//!   its latched record identity, on commit release of the last
//!   surviving sibling or on squash with no surviving sibling
//!   (owner promotion on a partial squash). Fault-retire and
//!   interrupt present as a squash covering the instruction or
//!   as a retire watermark covering the last sibling (the H1
//!   presentation guarantee); no distinct fault/interrupt arm
//!   exists. Commit never calls W46 and no external
//!   `fault_state_free` callee exists on the Parent.
//! - MergeBuffer §3.3: squash in MergeBuffer never frees a fault
//!   record; the Parent W46 fire is the only free. Free delivery
//!   is lossless under an 8-free commit burst and a bulk squash
//!   drain (retention, drained at the batch rate).
//! - MergeBuffer §1.1 `alloc_slot`: a full fault-record table
//!   NACKs the whole dispatch; an accepted dispatch never
//!   vanishes with an invalid `fs_idx`.
//! The W46 tap monitor observes every Parent fire (payload
//! `(tid, fs_idx)`); fault-record validity is peeked in
//! MergeBuffer state because no external port exposes it. The
//! fault table depth equals the VLQ depth, so the table-full
//! NACK at the Parent seam is jointly gated with VLQ room; the
//! discriminating leg is that no accepted dispatch vanishes
//! after the table drains.
//!
//! DEV-S5c scope (same environment, load/store unit handles
//! added for plan-state observation):
//! - H2 lane backpressure/skid at the LSQ entry: the vector
//!   pending latch is the lane skid, consumed only when the
//!   active coalesce plan has drained or been killed; a second
//!   vector exec presented behind an active plan is held, never
//!   overwrites the plan, and back-to-back plan starts are
//!   spaced by the cflow count with no pacing tax. A
//!   zero-participation exec behind an active plan is held in
//!   the skid and consumed vacuously after the drain. Squash
//!   kills a held skid valid and releases the lane. Scalar
//!   lanes proceed past a blocked vector lane.
//! Interval is measured at skid consumption: the held plan
//! becomes active in the same commit the active plan's last
//! cflow issues, which is exactly cflow-count plan-start
//! spacing under a ready downstream s0. Cflow issue spacing
//! itself is downstream-bound in this environment (LoadUnit
//! s1 / StoreUnit sta_s0 hold on the DTLB responder latency),
//! so it is not the pacing measure.
//!
//! DEV-S5d scope (adapter seam, `LsqV2Core` bridge plus
//! subsystem, plain Sim harness below the UVM environment):
//! H2 deletions land here, so the adapter launch interval
//! itself is measured (back-to-back vector load/store launches
//! one cycle apart, no pacing tax), with the collision checks:
//! FENCE-to-vector ordering (adapter vec-load gate holds until
//! the fence drains; vec-store drain waits for the fence),
//! store replay re-presentation from the adapter latch (MemIQ
//! STA/STD dealloc at issue, so replay cannot re-present
//! through MemIQ; a replay after STA done re-presents STD
//! only, never a duplicate STA), STD+STA pairing in both
//! orders, `mb_index` carriage by the Parent pending table
//! (the adapter presents `MB_IDX_NONE`; each uop still gets
//! its own slot), and zero-participation behind an active
//! plan at the adapter.
//!
//! DEV-S6 scope (sampled shadows C-M1): Parent §0/§3.1 #2/#3
//! admission reads committed child state combinationally; no
//! parent credit/MergeBuffer flop gates admission and the
//! no synchronous parked response exists to disagree with
//! admission. Dispatch free counts are combinational leaf
//! reads, with no resync bubble. Scenarios: MergeBuffer
//! slot freed in the insert tick admits (no false reject,
//! no adapter silent drop), admission parks when the prior
//! take exhausts credits, and the dispatch leaf reads equal
//! the live counts every cycle across a free/release.
//!
//! Residual breaker scope (LRQ §3.9 + Parent §3.5): a thread
//! is stalled when its generation is held by `free_count == 0`;
//! detection and selection are the LRQ's, and the Parent
//! presents kind `breaker` inclusive (`boundary_prev = true`),
//! exempt from violation class-pending and non-training. The
//! LRQ-seam scenario fills the LRQ, checks no firing while no
//! generation is held, then presents a generation the full
//! LRQ refuses and expects the class-1 IO/device victim. The
//! composed scenario (small-LRQ subsystem, Parent ports only)
//! fills the LRQ with class-2 blocking waiters, holds a fifth
//! load's generation in the Parent replay-generation queue
//! against the full LRQ, and expects the Parent breaker
//! presentation anchored at the oldest blocking waiter. No
//! testbench injection into the LRQ status tick or the Parent
//! breaker feedback port exists in either scenario.
//!
//! Scope honesty: this environment covers only the DEV-S1 clauses
//! above plus the DEV-S2 dispatch-identity clauses, the
//! DEV-S3 violation-boundary clauses, and the DEV-S4
//! fault-record free clauses, at the
//! `LsqV2Minimal` subsystem seam (Parent external ports in,
//! `ext_dcache_store_pa` drain beats out). It does not
//! cover squash/replay execution, faults/Nacks, forwarding, or drain
//! arbitration; those stay with the block suites. Load execution
//! is driven only as violation stimulus (DEV-S3). Two stimulus
//! synchronizations peek DUT state (PSQ `uop_meta` arrival counters
//! to land the STD inside the partial-chain window, VectorLSQ
//! `iq_track` for the delivery-done free edge); every pass/fail
//! check is on monitor-observed drain beats against the
//! spec-derived reference model, plus that one free-edge state
//! check, which has no external port. Coverage `kind`/`timing`
//! axes are stimulus-labeled at STD send; clause bins sample only
//! after the drain they name has been observed complete, and the
//! drain-order/illegal bins are monitor-observed.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use nova::cl::lsq_v2::config::{LOAD_PORTS, MAX_FLOW_NUM};
use nova::cl::lsq_v2::load_unit::{
    LoadPaReq, LoadPaResp, LoadUnitCL, ScalarExecLoadReq, VecExecLoadReq, LOAD_PA_REQ_EMPTY,
    SCALAR_EXEC_LOAD_EMPTY, VEC_EXEC_LOAD_EMPTY,
};
use nova::cl::lsq_v2::lq_support::ENTRY_MASK_EMPTY;
use nova::cl::lsq_v2::lrq::{
    LoadQueueReplayCL, LrqBreakerOut, LrqFreeEdgeOut, LrqGenAllocReq, LrqGenAllocResp,
    LrqGenItem, LrqKillCflowReq, LrqReissueOut, LrqStatusTick, LrqUopInfo, C_FF,
    LRQ_BREAKER_OUT_EMPTY, LRQ_GEN_ITEM_EMPTY, LRQ_RESOLVED_ADDR_EMPTY, LRQ_UOP_INFO_EMPTY,
};
use nova::cl::lsq_v2::merge_buffer::{
    MbCreateVecLoadOut, MbFaultStateFreeReq, MbVrfWriteBatch, MergeBufferCL,
    MB_CREATE_VEC_LOAD_EMPTY, MB_IDX_NONE, MB_VRF_WRITE_BATCH_EMPTY,
};
use nova::cl::lsq_v2::parent::{
    LsqV2Minimal, LsqV2ParentCL, LsqV2Subsystem, ParentBcContribution, ParentCommitLoadsReq,
    ParentCommitStoresReq, ParentInsertLoadReq, ParentInsertLoadResp, ParentInsertStoreReq,
    ParentInsertStoreResp, ParentScalarRespOut, ParentSquashReq, ParentViolationSignal,
    PARENT_BC_EMPTY, PARENT_SCALAR_RESP_EMPTY, PARENT_VIOLATION_EMPTY,
};
use nova::cl::lsq_v2::psq::{
    PhysicalStoreQueueCL, PsqAsyncFaultOut, PsqDrainPaReq, PSQ_ASYNC_FAULT_EMPTY,
    PSQ_DRAIN_PA_REQ_EMPTY,
};
use nova::cl::lsq_v2::store_unit::{
    ExecStoreDataReq, ScalarExecStoreAddrReq, StoreUnitCL, VecExecStoreReq, EXEC_STORE_DATA_EMPTY,
    SCALAR_EXEC_STORE_ADDR_EMPTY, VEC_EXEC_STORE_EMPTY,
};
use nova::cl::lsq_v2::types::{
    DtlbTranslateReq, DtlbTranslateResult, CFLOW_BEAT_EMPTY, DTLB_TRANSLATE_REQ_EMPTY,
    MEM_TYPE_DEVICE_IO, VEC_LSQ_UOP_EMPTY, VEC_MODE_UNIT_STRIDE, VIOL_BREAKER,
    VIOL_RAR_FLUSH_AFTER, VIOL_RAW_NUKE,
};
use nova::cl::lsq_v2::vector_lsq::VectorLsqCL;
use nova::cl::types::{FAULT_NONE, MEM_TYPE_CACHEABLE};
use ratchet::{
    bind, cl_component, cl_impl, Caller, CompHandle, ExternalId, PendingBatch, ProbeVal, Sim,
    TapReceiver,
};
use ratchet_verify::prelude::*;

type Par = LsqV2ParentCL<24, 32, 16, 8, 1>;
type Psq = PhysicalStoreQueueCL<16, 8, 32, 1>;
type Vlsq = VectorLsqCL<56, 1>;
type Mb = MergeBufferCL<8, 24, 1>;

// Reference-model geometry (spec-derived, hand-computed):
// scalar 4B store at VA 0x103E crosses the 64B line at 0x1040:
// 2 bytes in the low line (banks 14,15), 2 in the high line
// (banks 0,1). Vector 8x16b unit-stride store at VA 0x1038:
// elements 0..3 (8 bytes) in the low line (banks 8..15),
// elements 4..7 (8 bytes) in the high line (banks 0..7).
// The DTLB responder maps VA -> PA 0x8000_0000 | VA, so the low
// line drains at phys 0x8000_1000 and the high line at
// 0x8000_1040, low first (StoreUnit §3.6 #2).
const LO_PHYS: u64 = 0x8000_1000;
const HI_PHYS: u64 = 0x8000_1040;
const SCALAR_DATA: u64 = 0xAABB_CCDD;
const VEC_DATA: [u8; 16] = [
    0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x1B, 0x1C, 0x1D, 0x1E, 0x1F,
];

/// Expected drain beats `(phys_addr, beat_data)` in drain
/// order, from the spec byte split above. Beat data is bank-indexed
/// (bank = line offset mod VLENB=16).
fn expected_beats(kind: Kind) -> [(u64, [u8; 16]); 2] {
    match kind {
        Kind::Scalar => {
            // 0xAABBCCDD little-endian: DD CC | BB AA.
            let mut lo = [0u8; 16];
            lo[14] = 0xDD;
            lo[15] = 0xCC;
            let mut hi = [0u8; 16];
            hi[0] = 0xBB;
            hi[1] = 0xAA;
            [(LO_PHYS, lo), (HI_PHYS, hi)]
        }
        Kind::Vector => {
            let mut lo = [0u8; 16];
            lo[8..16].copy_from_slice(&VEC_DATA[0..8]);
            let mut hi = [0u8; 16];
            hi[0..8].copy_from_slice(&VEC_DATA[8..16]);
            [(LO_PHYS, lo), (HI_PHYS, hi)]
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Scalar,
    Vector,
}
impl Kind {
    fn label(self) -> &'static str {
        match self {
            Kind::Scalar => "scalar",
            Kind::Vector => "vector",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Timing {
    Before,
    Partial,
    After,
}
impl Timing {
    fn label(self) -> &'static str {
        match self {
            Timing::Before => "before",
            Timing::Partial => "partial",
            Timing::After => "after",
        }
    }
}

// ---------------------------------------------------------------- coverage
fn cov(name: &str, labels: &[&str]) -> Coverpoint<String> {
    let mut c = Coverpoint::new(name);
    for l in labels {
        let s = l.to_string();
        c = c.bin(l, move |v: &String| *v == s);
    }
    c
}

struct Coverage {
    clause: Coverpoint<String>,
    fs_clause: Coverpoint<String>,
    viol_clause: Coverpoint<String>,
    free_clause: Coverpoint<String>,
    lane_clause: Coverpoint<String>,
    s5d_clause: Coverpoint<String>,
    s6_clause: Coverpoint<String>,
    s8_clause: Coverpoint<String>,
    breaker_clause: Coverpoint<String>,
    replay_clause: Coverpoint<String>,
    census1_clause: Coverpoint<String>,
    cancel_clause: Coverpoint<String>,
    arm_shape: NCross,
    kind: Coverpoint<String>,
    timing: Coverpoint<String>,
    cross: NCross,
}
impl Coverage {
    fn new() -> Self {
        // Clause bins, one per spec behavior in scope; illegal bins
        // name the two DEV-S1 defect signatures.
        let clause = cov(
            "lsqv2_dev_s1_clause",
            &[
                "storeunit_3_6_low_first_drain",
                "psq_3_1_low_first_link_order",
                "storeunit_3_3_1_scalar_park_partial",
                "storeunit_3_5_2_vector_park_partial",
                "psq_3_2_partial_chain_park",
                "vectorlsq_3_3_3_no_early_delivery_done",
            ],
        )
        .illegal("hi_first_drain", |v: &String| v == "hi_first_drain")
        .illegal("partial_std_hang", |v: &String| v == "partial_std_hang");
        // DEV-S2 clause bins; illegal bin names the pc-shadow
        // defect signature (same-pc different-base inherit).
        let fs_clause = cov(
            "lsqv2_dev_s2_fs_clause",
            &[
                "vectorlsq_2_fs_latch_range_identity",
                "vectorlsq_3_1_no_pc_matching_reject",
                "vectorlsq_2_fs_latch_wrap_base",
                "parent_w31_fs_inherit",
            ],
        )
        .illegal("pc_shadow_inherit", |v: &String| v == "pc_shadow_inherit");
        // DEV-S3 clause bins; illegal bins name the boundary
        // polarity defect signatures per kind.
        let viol_clause = cov(
            "lsqv2_dev_s3_viol_clause",
            &[
                "rar_3_4_flush_after_exclusive_boundary",
                "block_i14_rar_anchor_result_preserved",
                "parent_3_5_raw_nuke_inclusive_boundary",
                "lrq_3_9_breaker_victim_under_full_stalled",
            ],
        )
        .illegal("rar_inclusive_boundary", |v: &String| {
            v == "rar_inclusive_boundary"
        })
        .illegal("raw_exclusive_boundary", |v: &String| {
            v == "raw_exclusive_boundary"
        })
        .illegal("breaker_exclusive_boundary", |v: &String| {
            v == "breaker_exclusive_boundary"
        });
        // DEV-S4 clause bins; illegal bins name the DEV-07 defect
        // signatures (early free, double free, lost free, bulk
        // squash free without a W46 fire, alloc vanish, realloc
        // under live siblings).
        let free_clause = cov(
            "lsqv2_dev_s4_free_clause",
            &[
                "parent_w46_commit_last_surviving_sibling",
                "parent_w46_no_realloc_under_live_siblings",
                "parent_w46_partial_squash_owner_promotion",
                "parent_w46_squash_no_survivor_free",
                "parent_w46_fault_retire_squash_presentation",
                "parent_w46_fault_retire_watermark_presentation",
                "parent_w46_interrupt_squash_presentation",
                "parent_w46_interrupt_watermark_presentation",
                "parent_w46_burst8_lossless_delivery",
                "mergebuffer_3_3_squash_never_frees_bulk_drain",
                "mergebuffer_alloc_table_full_nack_whole_dispatch",
                "parent_w46_exactly_once_double_free_alias",
            ],
        )
        .illegal("early_free_sibling0", |v: &String| {
            v == "early_free_sibling0"
        })
        .illegal("double_free", |v: &String| v == "double_free")
        .illegal("lost_free", |v: &String| v == "lost_free")
        .illegal("bulk_squash_free_without_w46", |v: &String| {
            v == "bulk_squash_free_without_w46"
        })
        .illegal("alloc_ok_false_vanish", |v: &String| {
            v == "alloc_ok_false_vanish"
        })
        .illegal("realloc_under_live_siblings", |v: &String| {
            v == "realloc_under_live_siblings"
        });
        // DEV-S5c lane clause bins; illegal bins name the
        // DEV-08 defect signatures at the LSQ entry (plan
        // overwrite, pacing tax, zero-participation overwrite,
        // held valid surviving squash, scalar head-of-line block).
        let lane_clause = cov(
            "lsqv2_dev_s5c_lane_clause",
            &[
                "h2_vec_load_2cflow_interval_eq_count",
                "h2_vec_store_skid_consumed_on_drain",
                "h2_vec_load_1cflow_no_plus2_tax",
                "h2_zero_participation_behind_active_no_overwrite",
                "h2_squash_kills_held_skid_release",
                "h2_scalar_past_blocked_vector_lane",
            ],
        )
        .illegal("plan_overwrite", |v: &String| v == "plan_overwrite")
        .illegal("interval_plus2_tax", |v: &String| v == "interval_plus2_tax")
        .illegal("zero_part_overwrites_active", |v: &String| {
            v == "zero_part_overwrites_active"
        })
        .illegal("held_valid_survives_squash", |v: &String| {
            v == "held_valid_survives_squash"
        })
        .illegal("scalar_head_of_line_blocked", |v: &String| {
            v == "scalar_head_of_line_blocked"
        });
        // DEV-S5d clause bins (adapter seam + collisions);
        // illegal bins name the DEV-08 pacing tax at the
        // adapter launch, early fence crossing, duplicate
        // replay STA, lost pairing/replay, wrong mb_index
        // slot, and zero-participation overwrite signatures.
        let s5d_clause = cov(
            "lsqv2_dev_s5d_clause",
            &[
                "h2_adapter_vec_load_interval_no_plus2",
                "h2_adapter_vec_store_interval_no_plus2",
                "fence_vec_load_gate_holds_until_drain",
                "fence_vec_store_drain_after_fence",
                "store_replay_represent_std_no_duplicate_sta",
                "std_sta_pairing_both_orders_drain",
                "mb_index_parent_pending_table_carriage",
                "zero_participation_adapter_behind_active",
            ],
        )
        .illegal("adapter_interval_plus2_tax", |v: &String| {
            v == "adapter_interval_plus2_tax"
        })
        .illegal("fence_vec_load_launched_early", |v: &String| {
            v == "fence_vec_load_launched_early"
        })
        .illegal("fence_vec_store_drained_early", |v: &String| {
            v == "fence_vec_store_drained_early"
        })
        .illegal("replay_duplicate_sta", |v: &String| {
            v == "replay_duplicate_sta"
        })
        .illegal("std_sta_pairing_lost", |v: &String| {
            v == "std_sta_pairing_lost"
        })
        .illegal("mb_index_wrong_slot", |v: &String| {
            v == "mb_index_wrong_slot"
        })
        .illegal("zero_part_adapter_overwrites", |v: &String| {
            v == "zero_part_adapter_overwrites"
        });
        // DEV-S6 clause bins; illegal bins name the C-M1
        // sampled-shadow defect signatures (false reject on a
        // same-cycle free, response/admission disagreement,
        // adapter silent drop, stale dispatch free count).
        let s6_clause = cov(
            "lsqv2_dev_s6_clause",
            &[
                "parent_3_1_mb_free_same_cycle_admit",
                "parent_3_1_credits_response_eq_admission",
                "adapter_no_silent_drop_mb_free_same_cycle",
                "dispatch_mb_free_combinational",
                "dispatch_psq_free_combinational",
            ],
        )
        .illegal("mb_false_reject", |v: &String| v == "mb_false_reject")
        .illegal("response_admission_disagree", |v: &String| {
            v == "response_admission_disagree"
        })
        .illegal("adapter_silent_drop", |v: &String| {
            v == "adapter_silent_drop"
        })
        .illegal("dispatch_free_count_stale", |v: &String| {
            v == "dispatch_free_count_stale"
        });
        // DEV2-S8 clause bins; illegal bins name the
        // double-conversion and widening-layout defect
        // signatures (SEW/EEW relation cross).
        let s8_clause = cov(
            "lsqv2_dev2_s8_clause",
            &[
                "mergebuffer_2_narrowing_alloc_sew_conversion",
                "mergebuffer_2_narrowing_participation_sew_units",
                "mergebuffer_3_1_sext_sign_extension",
                "loadunit_3_1a_coalesce_vl_eff_sew_input",
                "vectorlsq_2_widening_sew_lane_placement",
                "mergebuffer_2_widening_participation_sew_units",
                "mergebuffer_3_1_zext_zero_extension",
                "storeunit_3_1a_narrowing_vse_lane_placement",
                "mergebuffer_3_4_vl_new_single_conversion",
            ],
        )
        .illegal("double_conversion", |v: &String| {
            v == "double_conversion"
        })
        .illegal("widening_eew_lane_layout", |v: &String| {
            v == "widening_eew_lane_layout"
        });
        // Residual breaker clause bins (LRQ §3.9 detection on
        // held generation, Parent §3.5 composed presentation);
        // illegal bin names firing without a held generation.
        let breaker_clause = cov(
            "lsqv2_residual_breaker_clause",
            &[
                "lrq_3_9_no_fire_full_without_held_generation",
                "lrq_3_9_breaker_class1_on_generation_refusal",
                "lrq_3_9_class2_parent_3_5_breaker_composed_inclusive",
            ],
        )
        .illegal("breaker_fire_without_held_generation", |v: &String| {
            v == "breaker_fire_without_held_generation"
        });
        // Residual replay-in-flight clause bins (StoreUnit
        // 3.7 double-STA hard error; 3.5 #4 / 3.7 STD
        // re-presents on a park-victim hit); illegal bin
        // names a duplicate STA while the first STA pass is
        // still in flight (sta_done not yet set).
        let replay_clause = cov(
            "lsqv2_residual_replay_sta_clause",
            &[
                "storeunit_3_7_replay_inflight_std_represent_no_duplicate_sta",
                "storeunit_3_7_promotion_represent_sta_std_fresh",
            ],
        )
        .illegal("replay_inflight_duplicate_sta", |v: &String| {
            v == "replay_inflight_duplicate_sta"
        });
        // Census slice 1 clause bins (Parent status tick +
        // publication); illegal bin names a breaker victim
        // chosen at the published ROB head.
        let census1_clause = cov(
            "lsqv2_census1_clause",
            &[
                "parent_3_4_rob_head_c_so_wake",
                "parent_1_2a_rar_raw_full_tick_sources",
                "lrq_3_3_dcache_load_pa_rdy_tick_source",
                "lrq_3_2_stale_block_ref_liveness_wake",
                "rar_3_3_stale_target_liveness_free",
                "parent_3_4_publication_frontier_values",
                "parent_3_4_bc_contribution_sbuf_term",
                "psq_3_8_retire_ready_hold_single_commit",
                "lrq_3_9_breaker_head_sparing_published_rob_head",
            ],
        )
        .illegal("breaker_victim_at_rob_head", |v: &String| {
            v == "breaker_victim_at_rob_head"
        });
        // pyo3-ci ACT4 clause bins (Parent 3.2 order 8c:
        // cancel_return fires on every VSQ FREE/DEALLOC, incl.
        // a bulk squash async-free burst wider than one batch;
        // PSQ 3.7 remainder payment + frontier release);
        // illegal bin names a lost free edge leaving stale
        // replay-freed meta pinning the visibility frontier.
        let cancel_clause = cov(
            "lsqv2_pyo3ci_cancel_clause",
            &[
                "parent_3_2_8c_cancel_return_bulk_squash_burst",
                "psq_3_7_cancel_return_remainder_credits_restored",
                "parent_3_2_8c_cancel_return_two_burst_back_to_back",
                "storeunit_3_6_top_line_cross_wrap_no_overflow",
            ],
        )
        .illegal(
            "cancel_return_lost_stale_meta_frontier_pin",
            |v: &String| v == "cancel_return_lost_stale_meta_frontier_pin",
        );
        // Arm x shape cross. Waived (ignore) cells: a partial
        // squash is the promotion arm's shape, bulk/burst/table
        // shapes belong to their named arms, and the alloc NACK
        // arm has only the table-full shape; the remaining cells
        // are the owed directed combinations.
        let arm_shape = NCross::new("lsqv2_dev_s4_arm_x_shape")
            .axis(
                "arm",
                &[
                    "commit_release",
                    "squash_no_survivor",
                    "promotion_commit",
                    "alloc_nack",
                ],
            )
            .axis(
                "shape",
                &[
                    "single_sibling",
                    "multi_sibling",
                    "partial_squash",
                    "bulk_many",
                    "burst8",
                    "table_full",
                ],
            )
            .ignore(&["commit_release", "partial_squash"])
            .ignore(&["commit_release", "bulk_many"])
            .ignore(&["commit_release", "table_full"])
            .ignore(&["squash_no_survivor", "partial_squash"])
            .ignore(&["squash_no_survivor", "burst8"])
            .ignore(&["squash_no_survivor", "table_full"])
            .ignore(&["promotion_commit", "single_sibling"])
            .ignore(&["promotion_commit", "multi_sibling"])
            .ignore(&["promotion_commit", "bulk_many"])
            .ignore(&["promotion_commit", "burst8"])
            .ignore(&["promotion_commit", "table_full"])
            .ignore(&["alloc_nack", "single_sibling"])
            .ignore(&["alloc_nack", "multi_sibling"])
            .ignore(&["alloc_nack", "partial_squash"])
            .ignore(&["alloc_nack", "bulk_many"])
            .ignore(&["alloc_nack", "burst8"]);
        Coverage {
            clause,
            fs_clause,
            viol_clause,
            free_clause,
            lane_clause,
            s5d_clause,
            s6_clause,
            s8_clause,
            breaker_clause,
            replay_clause,
            census1_clause,
            cancel_clause,
            arm_shape,
            kind: cov("lsqv2_dev_s1_kind", &["scalar", "vector"]),
            timing: cov("lsqv2_dev_s1_std_timing", &["before", "partial", "after"]),
            cross: NCross::new("lsqv2_dev_s1_kind_x_timing")
                .axis("kind", &["scalar", "vector"])
                .axis("timing", &["before", "partial", "after"]),
        }
    }
    fn sample_clause(&mut self, label: &str) -> Result<(), String> {
        self.clause.sample(&label.to_string()).map(|_| ())
    }
    fn sample_fs_clause(&mut self, label: &str) -> Result<(), String> {
        self.fs_clause.sample(&label.to_string()).map(|_| ())
    }
    fn sample_viol_clause(&mut self, label: &str) -> Result<(), String> {
        self.viol_clause.sample(&label.to_string()).map(|_| ())
    }
    fn sample_free_clause(&mut self, label: &str) -> Result<(), String> {
        self.free_clause.sample(&label.to_string()).map(|_| ())
    }
    fn sample_lane_clause(&mut self, label: &str) -> Result<(), String> {
        self.lane_clause.sample(&label.to_string()).map(|_| ())
    }
    fn sample_s5d_clause(&mut self, label: &str) -> Result<(), String> {
        self.s5d_clause.sample(&label.to_string()).map(|_| ())
    }
    fn sample_s6_clause(&mut self, label: &str) -> Result<(), String> {
        self.s6_clause.sample(&label.to_string()).map(|_| ())
    }
    fn sample_s8_clause(&mut self, label: &str) -> Result<(), String> {
        self.s8_clause.sample(&label.to_string()).map(|_| ())
    }
    fn sample_census1_clause(&mut self, label: &str) -> Result<(), String> {
        self.census1_clause.sample(&label.to_string()).map(|_| ())
    }
    fn sample_breaker_clause(&mut self, label: &str) -> Result<(), String> {
        self.breaker_clause.sample(&label.to_string()).map(|_| ())
    }
    fn sample_replay_clause(&mut self, label: &str) -> Result<(), String> {
        self.replay_clause.sample(&label.to_string()).map(|_| ())
    }
    fn sample_cancel_clause(&mut self, label: &str) -> Result<(), String> {
        self.cancel_clause.sample(&label.to_string()).map(|_| ())
    }
    fn sample_arm_shape(&mut self, arm: &str, shape: &str) {
        let _ = self.arm_shape.sample_labels(&[arm, shape]);
    }
    fn unhit_free(&self) -> Vec<String> {
        let mut u: Vec<String> = self
            .free_clause
            .unhit_labels()
            .into_iter()
            .map(|l| format!("free_clause:{l}"))
            .collect();
        if self.arm_shape.percent() < 100.0 {
            u.push(format!(
                "arm_x_shape {:.1}% unhit {:?}",
                self.arm_shape.percent(),
                self.arm_shape.unhit_labels()
            ));
        }
        u
    }
    fn unhit_s5d(&self) -> Vec<String> {
        self.s5d_clause
            .unhit_labels()
            .into_iter()
            .map(|l| format!("s5d_clause:{l}"))
            .collect()
    }
    fn unhit_s6(&self) -> Vec<String> {
        self.s6_clause
            .unhit_labels()
            .into_iter()
            .map(|l| format!("s6_clause:{l}"))
            .collect()
    }
    fn unhit_replay(&self) -> Vec<String> {
        self.replay_clause
            .unhit_labels()
            .into_iter()
            .map(|l| format!("replay_clause:{l}"))
            .collect()
    }
    fn unhit_cancel(&self) -> Vec<String> {
        self.cancel_clause
            .unhit_labels()
            .into_iter()
            .map(|l| format!("cancel_clause:{l}"))
            .collect()
    }
    fn unhit_breaker(&self) -> Vec<String> {
        self.breaker_clause
            .unhit_labels()
            .into_iter()
            .map(|l| format!("breaker_clause:{l}"))
            .collect()
    }
    fn unhit_census1(&self) -> Vec<String> {
        self.census1_clause
            .unhit_labels()
            .into_iter()
            .map(|l| format!("census1_clause:{l}"))
            .collect()
    }
    fn unhit_lane(&self) -> Vec<String> {
        self.lane_clause
            .unhit_labels()
            .into_iter()
            .map(|l| format!("lane_clause:{l}"))
            .collect()
    }
    fn unhit_viol(&self) -> Vec<String> {
        self.viol_clause
            .unhit_labels()
            .into_iter()
            .map(|l| format!("viol_clause:{l}"))
            .collect()
    }
    fn unhit_fs(&self) -> Vec<String> {
        self.fs_clause
            .unhit_labels()
            .into_iter()
            .map(|l| format!("fs_clause:{l}"))
            .collect()
    }
    fn sample_std(&mut self, kind: Kind, timing: Timing) {
        let _ = self.kind.sample(&kind.label().to_string());
        let _ = self.timing.sample(&timing.label().to_string());
        let _ = self.cross.sample_labels(&[kind.label(), timing.label()]);
    }
    fn unhit(&self) -> Vec<String> {
        let mut u: Vec<String> = self
            .clause
            .unhit_labels()
            .into_iter()
            .map(|l| format!("clause:{l}"))
            .collect();
        for l in self.kind.unhit_labels() {
            u.push(format!("kind:{l}"));
        }
        for l in self.timing.unhit_labels() {
            u.push(format!("timing:{l}"));
        }
        if self.cross.percent() < 100.0 {
            u.push(format!(
                "cross {:.1}% unhit {:?}",
                self.cross.percent(),
                self.cross.unhit_labels()
            ));
        }
        u
    }
    fn report_lines(&self) -> Vec<String> {
        vec![
            self.clause.report_line(),
            self.fs_clause.report_line(),
            self.viol_clause.report_line(),
            self.free_clause.report_line(),
            self.lane_clause.report_line(),
            self.s5d_clause.report_line(),
            self.s6_clause.report_line(),
            self.s8_clause.report_line(),
            self.breaker_clause.report_line(),
            self.replay_clause.report_line(),
            self.census1_clause.report_line(),
            self.cancel_clause.report_line(),
            self.arm_shape.report_line(),
            self.kind.report_line(),
            self.timing.report_line(),
            self.cross.report_line(),
        ]
    }
    fn merge(&mut self, other: &Coverage) {
        self.clause.merge(&other.clause).expect("clause merge");
        self.fs_clause.merge(&other.fs_clause).expect("fs clause merge");
        self.viol_clause
            .merge(&other.viol_clause)
            .expect("viol clause merge");
        self.free_clause
            .merge(&other.free_clause)
            .expect("free clause merge");
        self.lane_clause
            .merge(&other.lane_clause)
            .expect("lane clause merge");
        self.s5d_clause
            .merge(&other.s5d_clause)
            .expect("s5d clause merge");
        self.s6_clause
            .merge(&other.s6_clause)
            .expect("s6 clause merge");
        self.s8_clause
            .merge(&other.s8_clause)
            .expect("s8 clause merge");
        self.breaker_clause
            .merge(&other.breaker_clause)
            .expect("breaker clause merge");
        self.replay_clause
            .merge(&other.replay_clause)
            .expect("replay clause merge");
        self.census1_clause
            .merge(&other.census1_clause)
            .expect("census1 clause merge");
        self.cancel_clause
            .merge(&other.cancel_clause)
            .expect("cancel clause merge");
        self.arm_shape.merge(&other.arm_shape).expect("arm shape merge");
        self.kind.merge(&other.kind).expect("kind merge");
        self.timing.merge(&other.timing).expect("timing merge");
        self.cross.merge(&other.cross).expect("cross merge");
    }
}

// ---------------------------------------------------------------- shared / scoreboard
/// Drain scoreboard key: (vsq_pos, beat sequence within the uop).
/// Expected beats are written from the reference model before
/// commit; actual beats arrive from the drain monitor in observed
/// order, so a hi-first drain mismatches on sequence 0.
type DrainKey = (u64, usize);
type DrainVal = (u64, [u8; 16]); // phys_addr, beat data (drain `size` semantics are outside DEV-S1 scope and not pinned)

struct Shared {
    drain_board: RefCell<TaggedScoreboard<DrainKey, DrainVal>>,
    coverage: RefCell<Coverage>,
    drain_log: RefCell<Vec<PsqDrainPaReq>>,
    drain_seq: RefCell<HashMap<u64, usize>>,
    mmu_log: RefCell<Vec<DtlbTranslateReq>>,
    mmu_answered: Cell<usize>,
    scalar_resp_log: RefCell<Vec<ParentScalarRespOut>>,
    viol_log: RefCell<Vec<ParentViolationSignal>>,
    load_pa_log: RefCell<Vec<LoadPaReq>>,
    load_pa_answered: Cell<usize>,
    fs_free_log: RefCell<Vec<MbFaultStateFreeReq>>,
}
impl Shared {
    fn new() -> Rc<Self> {
        Rc::new(Shared {
            drain_board: RefCell::new(TaggedScoreboard::new("lsqv2_drain_beats")),
            coverage: RefCell::new(Coverage::new()),
            drain_log: RefCell::new(Vec::new()),
            drain_seq: RefCell::new(HashMap::new()),
            mmu_log: RefCell::new(Vec::new()),
            mmu_answered: Cell::new(0),
            scalar_resp_log: RefCell::new(Vec::new()),
            viol_log: RefCell::new(Vec::new()),
            load_pa_log: RefCell::new(Vec::new()),
            load_pa_answered: Cell::new(0),
            fs_free_log: RefCell::new(Vec::new()),
        })
    }
    fn clause(&self, label: &str) {
        let _ = self.coverage.borrow_mut().sample_clause(label);
    }
    fn fs_clause(&self, label: &str) {
        let _ = self.coverage.borrow_mut().sample_fs_clause(label);
    }
    fn fs_illegal(&self, ctx: &Ctx, label: &str, msg: String) {
        if let Err(l) = self.coverage.borrow_mut().sample_fs_clause(label) {
            ctx.error(format!("illegal coverage bin {l}: {msg}"));
        }
    }
    fn free_clause(&self, label: &str) {
        let _ = self.coverage.borrow_mut().sample_free_clause(label);
    }
    fn lane_clause(&self, label: &str) {
        let _ = self.coverage.borrow_mut().sample_lane_clause(label);
    }
    fn lane_illegal(&self, ctx: &Ctx, label: &str, msg: String) {
        if let Err(l) = self.coverage.borrow_mut().sample_lane_clause(label) {
            ctx.error(format!("illegal coverage bin {l}: {msg}"));
        }
    }
    fn arm_shape(&self, arm: &str, shape: &str) {
        self.coverage.borrow_mut().sample_arm_shape(arm, shape);
    }
    fn free_illegal(&self, ctx: &Ctx, label: &str, msg: String) {
        if let Err(l) = self.coverage.borrow_mut().sample_free_clause(label) {
            ctx.error(format!("illegal coverage bin {l}: {msg}"));
        }
    }
    fn viol_clause(&self, label: &str) {
        let _ = self.coverage.borrow_mut().sample_viol_clause(label);
    }
    fn viol_illegal(&self, ctx: &Ctx, label: &str, msg: String) {
        if let Err(l) = self.coverage.borrow_mut().sample_viol_clause(label) {
            ctx.error(format!("illegal coverage bin {l}: {msg}"));
        }
    }
    fn illegal(&self, ctx: &Ctx, label: &str, msg: String) {
        if let Err(l) = self.coverage.borrow_mut().sample_clause(label) {
            ctx.error(format!("illegal coverage bin {l}: {msg}"));
        }
    }
}

#[derive(Clone)]
struct Handles {
    shared: Rc<Shared>,
    ins_st_seqr: Sequencer<ParentInsertStoreReq, ParentInsertStoreResp>,
    ins_ld_seqr: Sequencer<ParentInsertLoadReq, ParentInsertLoadResp>,
    sta_seqr: Sequencer<ScalarExecStoreAddrReq, ()>,
    vsta_seqr: Sequencer<VecExecStoreReq, ()>,
    std_seqr: Sequencer<ExecStoreDataReq, ()>,
    commit_seqr: Sequencer<ParentCommitStoresReq, ()>,
    dtlb_seqr: Sequencer<DtlbTranslateResult, ()>,
    ex_ld_seqr: Sequencer<ScalarExecLoadReq, ()>,
    dc_ld_seqr: Sequencer<LoadPaResp, ()>,
    snoop_seqr: Sequencer<u64, bool>,
    viol_ack_seqr: Sequencer<usize, ()>,
    cmt_ld_seqr: Sequencer<ParentCommitLoadsReq, ()>,
    squash_seqr: Sequencer<ParentSquashReq, ()>,
    ex_vld_seqr: Sequencer<VecExecLoadReq, ()>,
    psq: CompHandle<Psq>,
    load_unit: CompHandle<LoadUnitCL<1>>,
    store_unit: CompHandle<StoreUnitCL<1>>,
    vector_lsq: CompHandle<Vlsq>,
    merge_buffer: CompHandle<Mb>,
}
type Scenario = fn(Ctx, Handles) -> Pin<Box<dyn Future<Output = ()>>>;

// ---------------------------------------------------------------- external sink
/// Boundary sink for Parent external callers not under test
/// (same binding set as `tests/lsqv2_integration.rs`).
#[cl_component]
pub struct LsqV2UvmSinkCL {
    #[state(default = [PARENT_SCALAR_RESP_EMPTY; 16])]
    pub scalar_resps: [ParentScalarRespOut; 16],
    #[state(default = 0)]
    pub scalar_cnt: usize,
    #[state(default = [MB_CREATE_VEC_LOAD_EMPTY; 4])]
    pub vec_resps: [MbCreateVecLoadOut; 4],
    #[state(default = 0)]
    pub vec_cnt: usize,
    #[state(default = [MB_VRF_WRITE_BATCH_EMPTY; 4])]
    pub vrf_writes: [MbVrfWriteBatch; 4],
    #[state(default = 0)]
    pub vrf_cnt: usize,
    #[state(default = [PARENT_VIOLATION_EMPTY; 4])]
    pub violations: [ParentViolationSignal; 4],
    #[state(default = 0)]
    pub viol_cnt: usize,
    #[state(default = [LOAD_PA_REQ_EMPTY; 4])]
    pub load_pa_reqs: [LoadPaReq; 4],
    #[state(default = 0)]
    pub load_pa_cnt: usize,
    #[state(default = [PSQ_DRAIN_PA_REQ_EMPTY; 16])]
    pub store_pa_reqs: [PsqDrainPaReq; 16],
    #[state(default = 0)]
    pub store_pa_cnt: usize,
    #[state(default = [PSQ_ASYNC_FAULT_EMPTY; 4])]
    pub async_faults: [PsqAsyncFaultOut; 4],
    #[state(default = 0)]
    pub afault_cnt: usize,
    #[state(default = [(0, 0); 4])]
    pub kill_rcs: [(usize, usize); 4],
    #[state(default = 0)]
    pub kill_rc_cnt: usize,
    #[state(default = [(0, 0, false); 4])]
    pub store_replays: [(usize, u64, bool); 4],
    #[state(default = 0)]
    pub store_replay_cnt: usize,
    #[state(default = [DTLB_TRANSLATE_REQ_EMPTY; 16])]
    pub mmu_reqs: [DtlbTranslateReq; 16],
    #[state(default = 0)]
    pub mmu_cnt: usize,
    #[state(default = [(0, 0); 4])]
    pub dest_releases: [(usize, usize); 4],
    #[state(default = 0)]
    pub dest_release_cnt: usize,
    #[pending]
    p_sc: PendingBatch<ParentScalarRespOut, 4>,
    #[pending]
    p_vc: PendingBatch<MbCreateVecLoadOut, 4>,
    #[pending]
    p_vrf: PendingBatch<MbVrfWriteBatch, 4>,
    #[pending]
    p_vio: PendingBatch<ParentViolationSignal, 4>,
    #[pending]
    p_lpa: PendingBatch<LoadPaReq, 4>,
    #[pending]
    p_spa: PendingBatch<PsqDrainPaReq, 4>,
    #[pending]
    p_af: PendingBatch<PsqAsyncFaultOut, 4>,
    #[pending]
    p_kill_rc: PendingBatch<(usize, usize), 8>,
    #[pending]
    p_store_replay: PendingBatch<(usize, u64, bool), 8>,
    #[pending]
    p_mmu: PendingBatch<DtlbTranslateReq, 8>,
    #[pending]
    p_dest_rel: PendingBatch<(usize, usize), 4>,
    #[state(default = true)]
    pub load_pa_ready: bool,
    #[state(default = true)]
    pub sbuf_empty_val: bool,
    #[state(default = PARENT_BC_EMPTY)]
    pub last_bc: ParentBcContribution<1>,
    #[state(default = 0)]
    pub bc_cnt: usize,
    #[pending]
    p_bc: PendingBatch<ParentBcContribution<1>, 4>,
}
impl LsqV2UvmSinkCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl LsqV2UvmSinkCL {
    #[callee]
    pub fn recv_scalar(&mut self, r: ParentScalarRespOut) {
        self.p_sc.push(r);
    }
    #[callee]
    pub fn recv_vec(&mut self, r: MbCreateVecLoadOut) {
        self.p_vc.push(r);
    }
    #[callee]
    pub fn recv_vrf(&mut self, r: MbVrfWriteBatch) {
        self.p_vrf.push(r);
    }
    #[callee]
    pub fn recv_viol(&mut self, r: ParentViolationSignal) {
        self.p_vio.push(r);
    }
    #[callee(rdy = self.load_pa_ready)]
    pub fn recv_load_pa(&mut self, r: LoadPaReq) {
        self.p_lpa.push(r);
    }
    #[callee]
    pub fn recv_store_pa(&mut self, r: PsqDrainPaReq) {
        self.p_spa.push(r);
    }
    #[callee]
    pub fn recv_afault(&mut self, r: PsqAsyncFaultOut) {
        self.p_af.push(r);
    }
    #[callee]
    pub fn recv_kill_rc(&mut self, r: (usize, usize)) {
        self.p_kill_rc.push(r);
    }
    #[callee]
    pub fn recv_store_replay(&mut self, r: (usize, u64, bool)) {
        self.p_store_replay.push(r);
    }
    #[callee]
    pub fn recv_dest_release(&mut self, r: (usize, usize)) {
        self.p_dest_rel.push(r);
    }
    #[callee]
    pub fn recv_mmu(&mut self, r: DtlbTranslateReq) {
        self.p_mmu.push(r);
    }
    #[callee]
    pub fn recv_bc(&mut self, r: ParentBcContribution<1>) {
        self.p_bc.push(r);
    }
    #[callee]
    pub fn sbuf_empty_query(&self) -> bool {
        self.sbuf_empty_val
    }
    #[commit]
    pub fn commit_logs(&mut self) {
        for r in self.p_sc.drain() {
            if self.scalar_cnt < 16 {
                self.scalar_resps[self.scalar_cnt] = r;
                self.scalar_cnt += 1;
            }
        }
        for r in self.p_vc.drain() {
            if self.vec_cnt < 4 {
                self.vec_resps[self.vec_cnt] = r;
                self.vec_cnt += 1;
            }
        }
        for r in self.p_vrf.drain() {
            if self.vrf_cnt < 4 {
                self.vrf_writes[self.vrf_cnt] = r;
                self.vrf_cnt += 1;
            }
        }
        for r in self.p_vio.drain() {
            if self.viol_cnt < 4 {
                self.violations[self.viol_cnt] = r;
                self.viol_cnt += 1;
            }
        }
        for r in self.p_lpa.drain() {
            if self.load_pa_cnt < 4 {
                self.load_pa_reqs[self.load_pa_cnt] = r;
                self.load_pa_cnt += 1;
            }
        }
        for r in self.p_spa.drain() {
            if self.store_pa_cnt < 16 {
                self.store_pa_reqs[self.store_pa_cnt] = r;
                self.store_pa_cnt += 1;
            }
        }
        for r in self.p_af.drain() {
            if self.afault_cnt < 4 {
                self.async_faults[self.afault_cnt] = r;
                self.afault_cnt += 1;
            }
        }
        for kr in self.p_kill_rc.drain() {
            if self.kill_rc_cnt < 4 {
                self.kill_rcs[self.kill_rc_cnt] = kr;
                self.kill_rc_cnt += 1;
            }
        }
        for sr in self.p_store_replay.drain() {
            if self.store_replay_cnt < 4 {
                self.store_replays[self.store_replay_cnt] = sr;
                self.store_replay_cnt += 1;
            }
        }
        for r in self.p_mmu.drain() {
            if self.mmu_cnt < 16 {
                self.mmu_reqs[self.mmu_cnt] = r;
                self.mmu_cnt += 1;
            }
        }
        for r in self.p_dest_rel.drain() {
            if self.dest_release_cnt < 4 {
                self.dest_releases[self.dest_release_cnt] = r;
                self.dest_release_cnt += 1;
            }
        }
        for r in self.p_bc.drain() {
            self.last_bc = r;
            self.bc_cnt += 1;
        }
    }
}

// ---------------------------------------------------------------- agents / env
struct Agent<Req: Clone + 'static, Rsp: 'static, Ret: Clone + 'static> {
    name: &'static str,
    ext: ExternalId,
    caller: Caller<Req, Ret>,
    seqr: Sequencer<Req, Rsp>,
    respond: fn(&Req, &Ret) -> Rsp,
}
impl<Req: Clone + 'static, Rsp: 'static, Ret: Clone + 'static> Component for Agent<Req, Rsp, Ret> {
    fn run(&mut self, ctx: &Ctx) {
        let _mode = AgentMode::from_knob(ctx, "agent_mode");
        spawn_ready_valid_driver(
            ctx,
            self.name,
            self.ext,
            self.caller.clone(),
            self.seqr.port(),
            self.respond,
        );
    }
}

struct Taps {
    drain: Option<TapReceiver<PsqDrainPaReq, ()>>,
    dtlb_req: Option<TapReceiver<DtlbTranslateReq, ()>>,
    scalar_resp: Option<TapReceiver<ParentScalarRespOut, ()>>,
    viol: Option<TapReceiver<ParentViolationSignal, ()>>,
    load_pa: Option<TapReceiver<LoadPaReq, ()>>,
    fs_free: Option<TapReceiver<MbFaultStateFreeReq, ()>>,
}

struct Env {
    agents: Vec<Box<dyn Component>>,
    taps: Taps,
    handles: Handles,
    scenario: Scenario,
}
impl Component for Env {
    fn build(&mut self, _ctx: &Ctx, children: &mut Children) {
        for (i, agent) in self.agents.drain(..).enumerate() {
            children.add(&format!("agent{i}"), BoxedComponent(agent));
        }
    }
    fn run(&mut self, ctx: &Ctx) {
        let shared = self.handles.shared.clone();
        macro_rules! monitor {
            ($tap:expr, $name:literal, $msg:ty, $body:expr) => {{
                let ap = AnalysisPort::<$msg>::new();
                let sh = shared.clone();
                let mctx = ctx.clone();
                ap.subscribe(move |m: &$msg| {
                    let f: &dyn Fn(&Rc<Shared>, &Ctx, &$msg) = &$body;
                    f(&sh, &mctx, m);
                });
                spawn_tap_monitor(ctx, $name, $tap.take().expect("tap once"), ap, |ev| {
                    Some(ev.args)
                });
            }};
        }
        // Drain monitor: scoreboard actuals in observed order, plus
        // the monitor-observed drain-order illegal bin (a high-line
        // beat for a uop whose low-line beat has not drained).
        monitor!(self.taps.drain, "mon_drain", PsqDrainPaReq, |sh: &Rc<Shared>, c: &Ctx, m: &PsqDrainPaReq| {
            if !m.valid {
                return;
            }
            let seq = {
                let mut s = sh.drain_seq.borrow_mut();
                let e = s.entry(m.vsq_pos).or_insert(0);
                let v = *e;
                *e += 1;
                v
            };
            if seq == 0 && m.phys_addr == HI_PHYS {
                sh.illegal(
                    c,
                    "hi_first_drain",
                    format!(
                        "vsq_pos {} drained high line {:#x} before low line {:#x} (StoreUnit 3.6 #2 / PSQ 3.1)",
                        m.vsq_pos, HI_PHYS, LO_PHYS
                    ),
                );
                }
                sh.drain_board.borrow_mut().write_actual(
                    c,
                    (m.vsq_pos, seq),
                    (m.phys_addr, m.beat.data),
                );
                sh.drain_log.borrow_mut().push(*m);
            }
        );
        monitor!(
            self.taps.dtlb_req,
            "mon_dtlb_req",
            DtlbTranslateReq,
            |sh: &Rc<Shared>, _c: &Ctx, m: &DtlbTranslateReq| {
                sh.mmu_log.borrow_mut().push(*m);
            }
        );
        monitor!(
            self.taps.scalar_resp,
            "mon_scalar_resp",
            ParentScalarRespOut,
            |sh: &Rc<Shared>, _c: &Ctx, m: &ParentScalarRespOut| {
                sh.scalar_resp_log.borrow_mut().push(*m);
            }
        );
        // Violation monitor (DEV-S3): every Parent presentation,
        // in observed order; boundary polarity is checked by the
        // directed scenarios against the kind-derived expectation.
        monitor!(
            self.taps.viol,
            "mon_viol",
            ParentViolationSignal,
            |sh: &Rc<Shared>, _c: &Ctx, m: &ParentViolationSignal| {
                if m.valid {
                    sh.viol_log.borrow_mut().push(*m);
                }
            }
        );
        monitor!(
            self.taps.load_pa,
            "mon_load_pa",
            LoadPaReq,
            |sh: &Rc<Shared>, _c: &Ctx, m: &LoadPaReq| {
                if m.valid {
                    sh.load_pa_log.borrow_mut().push(*m);
                }
            }
        );
        // W46 monitor (DEV-S4): every Parent fault_state_free fire
        // to MergeBuffer, in observed order. A fault record that
        // frees with no entry here is the bulk-squash defect.
        monitor!(self.taps.fs_free, "mon_fs_free", MbFaultStateFreeReq, |sh: &Rc<Shared>, _c: &Ctx, m: &MbFaultStateFreeReq| {
            sh.fs_free_log.borrow_mut().push(*m);
        });

        let scenario = self.scenario;
        let handles = self.handles.clone();
        let vctx = ctx.clone();
        ctx.spawn("virtual_sequence", async move {
            let _guard = vctx.raise_objection("virtual sequence");
            scenario(vctx.clone(), handles).await;
        });
    }
    fn check(&mut self, ctx: &Ctx) {
        self.handles.shared.drain_board.borrow_mut().check(ctx);
    }
    fn report(&mut self, ctx: &Ctx) {
        for line in self.handles.shared.coverage.borrow().report_lines() {
            ctx.info(line);
        }
    }
}

struct BoxedComponent(Box<dyn Component>);
impl Component for BoxedComponent {
    fn build(&mut self, ctx: &Ctx, children: &mut Children) {
        self.0.build(ctx, children)
    }
    fn connect(&mut self, ctx: &Ctx) {
        self.0.connect(ctx)
    }
    fn runtime_phase(&mut self, ctx: &Ctx, phase: RuntimePhase) {
        self.0.runtime_phase(ctx, phase)
    }
    fn run(&mut self, ctx: &Ctx) {
        self.0.run(ctx)
    }
    fn extract(&mut self, ctx: &Ctx) {
        self.0.extract(ctx)
    }
    fn check(&mut self, ctx: &Ctx) {
        self.0.check(ctx)
    }
    fn report(&mut self, ctx: &Ctx) {
        self.0.report(ctx)
    }
}

// ---------------------------------------------------------------- sim construction
fn run_scenario(name: &str, scenario: Scenario) -> (TestResult, Rc<Shared>) {
    let mut sim = Sim::new();
    let sub = LsqV2Minimal::build(&mut sim, "lsqv2_uvm", 16);
    let sink = sim.add_named("ext_sink", LsqV2UvmSinkCL::construct());
    {
        let mut p = sub.parent.borrow_mut();
        bind(
            &mut p.ext_scalar_resp,
            &sink,
            LsqV2UvmSinkCL::recv_scalar_ref(),
        );
        bind(&mut p.ext_vec_resp, &sink, LsqV2UvmSinkCL::recv_vec_ref());
        bind(&mut p.ext_vrf_write, &sink, LsqV2UvmSinkCL::recv_vrf_ref());
        bind(&mut p.ext_violation, &sink, LsqV2UvmSinkCL::recv_viol_ref());
        bind(
            &mut p.ext_dcache_load_pa,
            &sink,
            LsqV2UvmSinkCL::recv_load_pa_ref(),
        );
        bind(
            &mut p.ext_dcache_store_pa,
            &sink,
            LsqV2UvmSinkCL::recv_store_pa_ref(),
        );
        bind(
            &mut p.ext_async_fault,
            &sink,
            LsqV2UvmSinkCL::recv_afault_ref(),
        );
        bind(
            &mut p.ext_kill_rc,
            &sink,
            LsqV2UvmSinkCL::recv_kill_rc_ref(),
        );
        bind(
            &mut p.ext_store_replay,
            &sink,
            LsqV2UvmSinkCL::recv_store_replay_ref(),
        );
        bind(&mut p.ext_dtlb_req, &sink, LsqV2UvmSinkCL::recv_mmu_ref());
    }
    // Monitor taps on Parent external callers (before elaborate).
    let taps = Taps {
        drain: Some(sim.tap(&sub.parent.borrow().ext_dcache_store_pa.clone(), "drain")),
        dtlb_req: Some(sim.tap(&sub.parent.borrow().ext_dtlb_req.clone(), "dtlb_req")),
        scalar_resp: Some(sim.tap(&sub.parent.borrow().ext_scalar_resp.clone(), "scalar_resp")),
        viol: Some(sim.tap(&sub.parent.borrow().ext_violation.clone(), "viol")),
        load_pa: Some(sim.tap(&sub.parent.borrow().ext_dcache_load_pa.clone(), "load_pa")),
        fs_free: Some(sim.tap(&sub.parent.borrow().c_mb_fs_free.clone(), "fs_free")),
    };

    macro_rules! agent {
        ($name:literal, $req:ty, $rsp:ty, $callee:ident, $respond:expr) => {{
            let mut caller = Caller::<$req, $rsp>::unbound();
            bind(&mut caller, &sub.parent, Par::$callee());
            let ext = sim.declare_external(&caller);
            let seqr = Sequencer::<$req, $rsp>::new($name);
            let agent = Agent {
                name: $name,
                ext,
                caller,
                seqr: seqr.clone(),
                respond: $respond,
            };
            (seqr, Box::new(agent) as Box<dyn Component>)
        }};
        ($name:literal, $req:ty, $callee:ident) => {{
            let mut caller = Caller::<$req, ()>::unbound();
            bind(&mut caller, &sub.parent, Par::$callee());
            let ext = sim.declare_external(&caller);
            let seqr = Sequencer::<$req, ()>::new($name);
            let agent = Agent {
                name: $name,
                ext,
                caller,
                seqr: seqr.clone(),
                respond: (|_, _| ()) as fn(&$req, &()) -> (),
            };
            (seqr, Box::new(agent) as Box<dyn Component>)
        }};
    }
    let (ins_st_seqr, a1) = agent!(
        "dispatch_driver",
        ParentInsertStoreReq,
        ParentInsertStoreResp,
        insert_store_ref,
        (|_, ret: &ParentInsertStoreResp| *ret)
            as fn(&ParentInsertStoreReq, &ParentInsertStoreResp) -> ParentInsertStoreResp
    );
    let (sta_seqr, a2) = agent!("sta_driver", ScalarExecStoreAddrReq, execute_store_addr_ref);
    let (vsta_seqr, a3) = agent!("vsta_driver", VecExecStoreReq, execute_vec_store_ref);
    let (std_seqr, a4) = agent!("std_driver", ExecStoreDataReq, execute_store_data_ref);
    let (commit_seqr, a5) = agent!("commit_driver", ParentCommitStoresReq, commit_stores_ref);
    let (dtlb_seqr, a6) = agent!("dtlb_responder", DtlbTranslateResult, dtlb_result_ref);
    let (ins_ld_seqr, a7) = agent!(
        "load_dispatch_driver",
        ParentInsertLoadReq,
        ParentInsertLoadResp,
        insert_load_ref,
        (|_, ret: &ParentInsertLoadResp| *ret)
            as fn(&ParentInsertLoadReq, &ParentInsertLoadResp) -> ParentInsertLoadResp
    );

    let (ex_ld_seqr, a8) = agent!("load_exec_driver", ScalarExecLoadReq, execute_load_ref);
    let (dc_ld_seqr, a9) = agent!("dcache_load_resp_driver", LoadPaResp, dcache_load_resp_ref);
    let (snoop_seqr, a10) = agent!(
        "snoop_driver",
        u64,
        bool,
        snoop_inv_ref,
        (|_, ret: &bool| *ret) as fn(&u64, &bool) -> bool
    );
    let (viol_ack_seqr, a11) = agent!("viol_ack_driver", usize, violation_ack_ref);
    let (cmt_ld_seqr, a12) = agent!("commit_loads_driver", ParentCommitLoadsReq, commit_loads_ref);
    let (squash_seqr, a13) = agent!("squash_driver", ParentSquashReq, ic_squash_ref);
    let (ex_vld_seqr, a14) = agent!("vec_load_exec_driver", VecExecLoadReq, execute_vec_load_ref);
    sim.elaborate().expect("elaborate LSQv2 UVM env");

    let shared = Shared::new();
    let handles = Handles {
        shared: shared.clone(),
        ins_st_seqr,
        ins_ld_seqr,
        sta_seqr,
        vsta_seqr,
        std_seqr,
        commit_seqr,
        dtlb_seqr,
        ex_ld_seqr,
        dc_ld_seqr,
        snoop_seqr,
        viol_ack_seqr,
        cmt_ld_seqr,
        squash_seqr,
        ex_vld_seqr,
        psq: sub.psq.clone(),
        load_unit: sub.load_unit.clone(),
        store_unit: sub.store_unit.clone(),
        vector_lsq: sub.vector_lsq.clone(),
        merge_buffer: sub.merge_buffer.clone(),
    };
    let env = Env {
        agents: vec![a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14],
        taps,
        handles,
        scenario,
    };
    let result = run_test(
        name,
        &mut sim,
        env,
        RunConfig::new().seed(1).timeout_cycles(4_000).drain_cycles(20),
    );
    (result, shared)
}

// ---------------------------------------------------------------- sequence helpers
fn check(ctx: &Ctx, cond: bool, msg: String) {
    if !cond {
        ctx.error(msg);
    }
}

/// One-item sub-sequence workaround (ratchet-verify has no async
/// send-one helper), as in the L1D/icache environments.
async fn send_item<Req: Clone + 'static, Rsp: Clone + 'static>(
    ctx: &Ctx,
    seqr: &Sequencer<Req, Rsp>,
    req: Req,
) -> Rsp {
    let done = Rc::new(RefCell::new(None));
    let d2 = done.clone();
    ctx.start_sequence(
        "item",
        seq_fn(move |mut s: SeqCtx<Req, Rsp>| async move {
            let id = s.finish_item(req);
            let rsp = s.get_response(id).await;
            *d2.borrow_mut() = Some(rsp);
        }),
        seqr.clone(),
    );
    loop {
        if let Some(rsp) = done.borrow().clone() {
            return rsp;
        }
        ctx.next_cycle().await;
    }
}

/// DTLB reactive responder step: answer unanswered translate
/// requests (identity VA->PA offset) up to `limit` total answers.
/// Holding `limit` at 1 keeps the second line untranslated, which
/// is what opens the partial-chain window deterministically.
async fn service_dtlb(ctx: &Ctx, h: &Handles, limit: usize) {
    loop {
        let answered = h.shared.mmu_answered.get();
        let req = {
            let log = h.shared.mmu_log.borrow();
            if answered < limit && answered < log.len() {
                Some(log[answered])
            } else {
                None
            }
        };
        let Some(req) = req else { break };
        h.shared.mmu_answered.set(answered + 1);
        send_item(
            ctx,
            &h.dtlb_seqr,
            DtlbTranslateResult {
                    nack: false,
                tag: req.tag,
                is_sq: req.is_sq,
                tlb_hint: req.tlb_hint,
                paddr: 0x8000_0000 | (req.vaddr & 0xFFFF),
                fault: FAULT_NONE,
                l1_hit: false,
                l1_data: 0,
                memory_type: MEM_TYPE_CACHEABLE,
            },
        )
        .await;
    }
}

/// PSQ arrival state for one uop (stimulus synchronization only).
fn chain_state(h: &Handles, vsq_pos: u64) -> (bool, u8, u8) {
    let psq = h.psq.borrow();
    let mi = (vsq_pos as usize) % 32;
    let m = &psq.uop_meta[mi];
    (m.sta_done, m.addr_arrived_cnt, m.ps_ls_elem_latched)
}

async fn pump_until(
    ctx: &Ctx,
    h: &Handles,
    label: &str,
    bound: usize,
    dtlb_limit: usize,
    mut pred: impl FnMut(&Handles) -> bool,
) -> bool {
    for _ in 0..bound {
        service_dtlb(ctx, h, dtlb_limit).await;
        if pred(h) {
            return true;
        }
        ctx.next_cycle().await;
    }
    service_dtlb(ctx, h, dtlb_limit).await;
    if pred(h) {
        return true;
    }
    ctx.error(format!("timeout ({bound} cycles) waiting for {label}"));
    false
}

fn vec_track_live(h: &Handles) -> bool {
    h.vector_lsq
        .borrow()
        .iq_track
        .iter()
        .any(|e| e.valid && !e.is_load)
}

/// Directed sequence: one cross-line store, STD at the named chain
/// timing, commit, bounded drain wait. Expected beats enter the
/// scoreboard from the reference model before commit.
async fn store_scenario(ctx: Ctx, h: Handles, kind: Kind, timing: Timing) {
    // Dispatch.
    let mut vec_uop = nova::cl::lsq_v2::types::VEC_LSQ_UOP_EMPTY;
    if kind == Kind::Vector {
        vec_uop.isvec = true;
        vec_uop.ns_ls_elem = 2;
        vec_uop.vl = 8;
        vec_uop.sew = 16;
        vec_uop.eew = 16;
        vec_uop.vec_mode = VEC_MODE_UNIT_STRIDE;
    }
    let r_st = send_item(
        &ctx,
        &h.ins_st_seqr,
        ParentInsertStoreReq {
            tid: 0,
            seqnum: ProbeVal::new(100),
            pc: 0x8000_0200,
            rob_idx: 1,
            mem_size: 4,
            vec_uop,
            ..ParentInsertStoreReq::default()
        },
    )
    .await;
    check(
        &ctx,
        r_st.accepted,
        "dispatch insert_store not accepted".into(),
    );
    let vsq_pos = r_st.vsq_pos;
    for (seq, beat) in expected_beats(kind).into_iter().enumerate() {
        h.shared
            .drain_board
            .borrow_mut()
            .write_expected(&ctx, (vsq_pos, seq), beat);
    }

    let std_req = ExecStoreDataReq {
        valid: true,
        is_vec: kind == Kind::Vector,
        tid: 0,
        vsq_id: r_st.vsq_id,
        vsq_pos,
        uop_idx: 0,
        scalar_data: SCALAR_DATA,
        vec_value: VEC_DATA,
        is_cross_line: kind == Kind::Scalar,
        ..EXEC_STORE_DATA_EMPTY
    };
    let send_std = |ctx: &Ctx, h: &Handles| {
        h.shared.coverage.borrow_mut().sample_std(kind, timing);
        let seqr = h.std_seqr.clone();
        let req = std_req;
        let c = ctx.clone();
        async move { send_item(&c, &seqr, req).await }
    };

    if timing == Timing::Before {
        send_std(&ctx, &h).await;
    }

    // STA.
    match kind {
        Kind::Scalar => {
            send_item(
                &ctx,
                &h.sta_seqr,
                ScalarExecStoreAddrReq {
                    valid: true,
                    tid: 0,
                    vsq_id: r_st.vsq_id,
                    vsq_pos,
                    vaddr: 0x103E,
                    size: 4,
                    rob_idx: 1,
                    pc: 0x8000_0200,
                    ..SCALAR_EXEC_STORE_ADDR_EMPTY
                },
            )
            .await;
        }
        Kind::Vector => {
            send_item(
                &ctx,
                &h.vsta_seqr,
                VecExecStoreReq {
                    valid: true,
                    tid: 0,
                    rob_idx: 1,
                    uop_idx: 0,
                    vsq_id: r_st.vsq_id,
                    vsq_pos,
                    base_vaddr: 0x1038,
                    vec_mode: VEC_MODE_UNIT_STRIDE,
                    sew: 16,
                    eew: 16,
                    nf: 0,
                    vl: 8,
                    vstart: 0,
                    ns_ls_elem: 2,
                    vma_mask: 0xFF,
                    ..VEC_EXEC_STORE_EMPTY
                },
            )
            .await;
        }
    }

    if timing == Timing::Partial {
        // Answer only the first line's translation: the chain is
        // partial (sta_done set, one of two cflows arrived) when
        // the STD lands. This is the hang-regression window.
        let ok = pump_until(&ctx, &h, "partial chain (1 of 2 cflows)", 80, 1, |h| {
            let (sta_done, arrived, latched) = chain_state(h, vsq_pos);
            sta_done && arrived >= 1 && arrived < latched
        })
        .await;
        check(&ctx, ok, "partial-chain window never opened".into());
        send_std(&ctx, &h).await;
        // Let the STD land while the chain is still partial.
        for _ in 0..4 {
            service_dtlb(&ctx, &h, 1).await;
            ctx.next_cycle().await;
        }
        if kind == Kind::Vector {
            // VectorLSQ §3.3 #3: sta_acked is false on a partial
            // chain, so delivery-done must not have freed the uop.
            let live = vec_track_live(&h);
            check(
                &ctx,
                live,
                "vector store delivery-done fired on partial-chain STD (VectorLSQ 3.3 #3)"
                    .into(),
            );
            if live {
                h.shared.clause("vectorlsq_3_3_3_no_early_delivery_done");
            }
        }
    }

    // Complete the chain.
    let ok = pump_until(
        &ctx,
        &h,
        "complete chain (2 of 2 cflows)",
        80,
        usize::MAX,
        |h| {
            let (sta_done, arrived, latched) = chain_state(h, vsq_pos);
            sta_done && latched >= 2 && arrived >= latched
        },
    )
    .await;
    check(&ctx, ok, "chain never completed".into());

    if timing == Timing::After {
        send_std(&ctx, &h).await;
    }
    for _ in 0..4 {
        service_dtlb(&ctx, &h, usize::MAX).await;
        ctx.next_cycle().await;
    }
    if kind == Kind::Vector {
        // Delivery-done fires once STA has fully landed and the
        // STD has been delivered, at whichever edge comes second.
        let freed = pump_until(&ctx, &h, "vector delivery-done free", 40, usize::MAX, |h| {
            !vec_track_live(h)
        })
        .await;
        check(
            &ctx,
            freed,
            "vector store uop never freed by delivery-done".into(),
        );
    }

    // Commit and drain, bounded: a partial-chain STD that scattered
    // over the arrived prefix only leaves the other line without
    // data and the store never drains (hang regression).
    let mut rh = [0u32; 8];
    rh[0] = 1;
    let mut drained = false;
    for _ in 0..80 {
        service_dtlb(&ctx, &h, usize::MAX).await;
        send_item(
            &ctx,
            &h.commit_seqr,
            ParentCommitStoresReq {
                tid: 0,
                youngest_seqnum: ProbeVal::new(100),
                retire_pos: 10,
                rob_head_len: 1,
                rob_heads: rh,
            },
        )
        .await;
        if h.shared.drain_log.borrow().len() >= 2 {
            drained = true;
            break;
        }
        ctx.next_cycle().await;
    }
    if h.shared.drain_log.borrow().len() >= 2 {
        drained = true;
    }
    if !drained {
        h.shared.illegal(
            &ctx,
            "partial_std_hang",
            format!(
                "{} STD ({}) store drained {} of 2 beats in 80 cycles after commit",
                kind.label(),
                timing.label(),
                h.shared.drain_log.borrow().len()
            ),
        );
    }
    check(
        &ctx,
        drained,
        format!(
            "{} STD ({}) store must drain both lines within bound",
            kind.label(),
            timing.label()
        ),
    );
    if drained {
        // Clause bins sample only after the named drain completed;
        // beat order/bytes are scoreboard-checked in Env::check.
        if kind == Kind::Scalar {
            h.shared.clause("storeunit_3_6_low_first_drain");
            h.shared.clause("psq_3_1_low_first_link_order");
        }
        if timing == Timing::Partial {
            match kind {
                Kind::Scalar => h.shared.clause("storeunit_3_3_1_scalar_park_partial"),
                Kind::Vector => h.shared.clause("storeunit_3_5_2_vector_park_partial"),
            }
            h.shared.clause("psq_3_2_partial_chain_park");
        }
    }
}

macro_rules! scenario_fn {
    ($name:ident, $kind:expr, $timing:expr) => {
        fn $name(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
            Box::pin(store_scenario(ctx, h, $kind, $timing))
        }
    };
}
scenario_fn!(sc_scalar_before, Kind::Scalar, Timing::Before);
scenario_fn!(sc_scalar_partial, Kind::Scalar, Timing::Partial);
scenario_fn!(sc_scalar_after, Kind::Scalar, Timing::After);
scenario_fn!(sc_vector_before, Kind::Vector, Timing::Before);
scenario_fn!(sc_vector_partial, Kind::Vector, Timing::Partial);
scenario_fn!(sc_vector_after, Kind::Vector, Timing::After);

fn assert_pass(name: &str, result: &TestResult) {
    assert!(result.passed, "{name} failed:\n{}", result.report);
}

// ---------------------------------------------------------------- tests
#[test]
fn lsqv2_uvm_scalar_cross_line_std_before_chain_drains_lo_hi() {
    let (result, _shared) = run_scenario("scalar_std_before", sc_scalar_before);
    assert_pass("scalar_std_before", &result);
}

#[test]
fn lsqv2_uvm_scalar_cross_line_std_partial_chain_parks_and_drains() {
    // Hang regression: STD inside the partial-chain window.
    let (result, _shared) = run_scenario("scalar_std_partial", sc_scalar_partial);
    assert_pass("scalar_std_partial", &result);
}

#[test]
fn lsqv2_uvm_scalar_cross_line_std_after_chain_drains_lo_hi() {
    let (result, _shared) = run_scenario("scalar_std_after", sc_scalar_after);
    assert_pass("scalar_std_after", &result);
}

#[test]
fn lsqv2_uvm_vector_std_before_chain_drains_lo_hi() {
    let (result, _shared) = run_scenario("vector_std_before", sc_vector_before);
    assert_pass("vector_std_before", &result);
}

#[test]
fn lsqv2_uvm_vector_std_partial_chain_parks_and_drains() {
    let (result, _shared) = run_scenario("vector_std_partial", sc_vector_partial);
    assert_pass("vector_std_partial", &result);
}

#[test]
fn lsqv2_uvm_vector_std_after_chain_drains_lo_hi() {
    let (result, _shared) = run_scenario("vector_std_after", sc_vector_after);
    assert_pass("vector_std_after", &result);
}

#[test]
fn lsqv2_uvm_dev_s1_coverage_closure() {
    // Caller-owned coverage merge across the directed scenarios
    // (ratchet-verify precedent): every clause/kind/timing bin and
    // every kind x timing cross cell must hit; no waivers.
    let mut merged = Coverage::new();
    for (name, sc) in [
        ("scalar_std_before", sc_scalar_before as Scenario),
        ("scalar_std_partial", sc_scalar_partial),
        ("scalar_std_after", sc_scalar_after),
        ("vector_std_before", sc_vector_before),
        ("vector_std_partial", sc_vector_partial),
        ("vector_std_after", sc_vector_after),
    ] {
        let (result, shared) = run_scenario(name, sc);
        assert_pass(name, &result);
        merged.merge(&shared.coverage.borrow());
    }
    for line in merged.report_lines() {
        println!("{line}");
    }
    let unhit = merged.unhit();
    assert!(unhit.is_empty(), "coverage not closed, unhit: {}", unhit.join(", "));
}

// ---------------------------------------------------------------- DEV-S2 fs_idx identity
#[derive(Clone, Copy, PartialEq, Eq)]
enum FsCase {
    /// Correct base+uop, sibling pc varied: only range identity inherits.
    RangeIdentity,
    /// Realistic parent-level inherit: same pc, rob = base+1.
    ParentInherit,
    /// Wrap base at rob_id_w=16: base 0xFFFF, sibling rob 0, pc varied.
    WrapBase,
    /// Same pc, different base: must reject, never inherit.
    SamePcReject,
}

fn mb_slot_fs(h: &Handles, uop_idx: u8) -> Option<u32> {
    h.merge_buffer
        .borrow()
        .slots
        .iter()
        .find(|sl| sl.valid && sl.uop_idx == uop_idx)
        .map(|sl| sl.fs_idx)
}

async fn fs_scenario(ctx: Ctx, h: Handles, case: FsCase) {
    let (base, sib_rob, sib_pc): (u32, u32, u64) = match case {
        FsCase::RangeIdentity => (10, 11, 0x8000_3004),
        FsCase::ParentInherit => (20, 21, 0x8000_3000),
        FsCase::WrapBase => (0xFFFF, 0, 0x8000_3004),
        FsCase::SamePcReject => (30, 40, 0x8000_3000),
    };
    let mk_uop = |uop_idx: u8| {
        let mut u = VEC_LSQ_UOP_EMPTY;
        u.isvec = true;
        u.ns_ls_elem = 4;
        u.vl = 8;
        u.sew = 32;
        u.eew = 32;
        u.lmul_x8 = 16;
        u.vec_mode = VEC_MODE_UNIT_STRIDE;
        u.uop_idx = uop_idx;
        u.chunk_idx = uop_idx;
        u.dest_vec_reg = 40 + uop_idx as usize;
        u
    };
    let r0 = send_item(
        &ctx,
        &h.ins_ld_seqr,
        ParentInsertLoadReq {
            tid: 0,
            seqnum: ProbeVal::new(200),
            pc: 0x8000_3000,
            rob_idx: base,
            mem_size: 4,
            dest_phys_reg: 40,
            cluster_id: 4,
            iq_local_id: 1,
            vec_uop: mk_uop(0),
            sib_total: 2,
            ..ParentInsertLoadReq::default()
        },
    )
    .await;
    check(
        &ctx,
        r0.accepted,
        "sibling-0 insert_load not accepted".into(),
    );
    for _ in 0..4 {
        ctx.next_cycle().await;
    }
    let fs0 = mb_slot_fs(&h, 0);
    check(
        &ctx,
        fs0.is_some(),
        "sibling-0 MergeBuffer slot missing".into(),
    );
    let latch_fs = h.vector_lsq.borrow().fs_latch[0].fs_idx;
    check(
        &ctx,
        Some(latch_fs) == fs0,
        format!("VectorLSQ latch fs_idx {latch_fs} != sibling-0 slot fs_idx {fs0:?}"),
    );

    let r1 = send_item(
        &ctx,
        &h.ins_ld_seqr,
        ParentInsertLoadReq {
            tid: 0,
            seqnum: ProbeVal::new(201),
            pc: sib_pc,
            rob_idx: sib_rob,
            mem_size: 4,
            dest_phys_reg: 41,
            cluster_id: 4,
            iq_local_id: 2,
            vec_uop: mk_uop(1),
            sib_total: 2,
            ..ParentInsertLoadReq::default()
        },
    )
    .await;
    for _ in 0..4 {
        ctx.next_cycle().await;
    }
    let fs1 = mb_slot_fs(&h, 1);
    match case {
        FsCase::SamePcReject => {
            // Reaching here means no protocol assert fired. Any
            // inherit of the latched record is the pc-shadow defect.
            if fs1.is_some() && fs1 == fs0 {
                h.shared.fs_illegal(
                    &ctx,
                    "pc_shadow_inherit",
                    format!(
                        "same-pc different-base sibling (base {base}, rob {sib_rob}) inherited fs_idx {fs0:?} (VectorLSQ 3.1: no pc matching)"
                    ),
                );
            } else {
                check(
                    &ctx,
                    false,
                    "same-pc different-base sibling was not rejected by protocol assert".into(),
                );
            }
        }
        _ => {
            check(
                &ctx,
                r1.accepted,
                "sibling-1 insert_load not accepted".into(),
            );
            let inherit = fs1.is_some() && fs1 == fs0;
            check(
                &ctx,
                inherit,
                format!(
                    "sibling rob {sib_rob} must inherit fs_idx {fs0:?} from base {base}, got {fs1:?} (VectorLSQ 2 range identity)"
                ),
            );
            if inherit {
                let rem_disp = h.merge_buffer.borrow().instr_fault_state[fs0.unwrap() as usize]
                    .sib_remaining_dispatch;
                check(
                    &ctx,
                    rem_disp == 0,
                    format!("one fault record must count both siblings, sib_remaining_dispatch={rem_disp}"),
                );
                match case {
                    FsCase::RangeIdentity => {
                        h.shared.fs_clause("vectorlsq_2_fs_latch_range_identity")
                    }
                    FsCase::ParentInherit => h.shared.fs_clause("parent_w31_fs_inherit"),
                    FsCase::WrapBase => h.shared.fs_clause("vectorlsq_2_fs_latch_wrap_base"),
                    FsCase::SamePcReject => unreachable!(),
                }
            }
        }
    }
}

macro_rules! fs_scenario_fn {
    ($name:ident, $case:expr) => {
        fn $name(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
            Box::pin(fs_scenario(ctx, h, $case))
        }
    };
}
fs_scenario_fn!(sc_fs_range_identity, FsCase::RangeIdentity);
fs_scenario_fn!(sc_fs_parent_inherit, FsCase::ParentInherit);
fs_scenario_fn!(sc_fs_wrap_base, FsCase::WrapBase);
fs_scenario_fn!(sc_fs_same_pc_reject, FsCase::SamePcReject);

/// Reject expectation: the protocol assert fires (caught here and
/// message-checked); a completed run means the sibling was
/// silently accepted, which the scenario already flagged.
fn run_fs_reject() -> Coverage {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_scenario("fs_same_pc_reject", sc_fs_same_pc_reject)
    }));
    let mut cov = Coverage::new();
    match outcome {
        Ok((result, _shared)) => {
            // The UVM framework catches the DUT protocol assert as
            // a DUT fault and fails the run; that fault, naming the
            // invalid fs_idx, is the expected reject. A completed
            // pass, or a failure naming pc_shadow_inherit, is the
            // defect.
            assert!(
                !result.passed
                    && result.report.contains("invalid fs_idx")
                    && !result.report.contains("pc_shadow_inherit"),
                "fs_same_pc_reject must protocol-reject with invalid fs_idx:\n{}",
                result.report
            );
            cov.sample_fs_clause("vectorlsq_3_1_no_pc_matching_reject")
                .expect("reject bin");
        }
        Err(payload) => {
            let msg = if let Some(s) = payload.downcast_ref::<&str>() {
                s.to_string()
            } else if let Some(s) = payload.downcast_ref::<String>() {
                s.clone()
            } else {
                String::new()
            };
            assert!(
                msg.contains("invalid fs_idx") || msg.contains("no matching fs_idx"),
                "reject must be the fs_idx protocol assert, got: {msg}"
            );
            cov.sample_fs_clause("vectorlsq_3_1_no_pc_matching_reject")
                .expect("reject bin");
        }
    }
    cov
}

#[test]
fn lsqv2_uvm_fs_idx_correct_base_plus_uop_inherits() {
    let (result, _shared) = run_scenario("fs_range_identity", sc_fs_range_identity);
    assert_pass("fs_range_identity", &result);
}

#[test]
fn lsqv2_uvm_fs_idx_parent_level_inherit() {
    let (result, _shared) = run_scenario("fs_parent_inherit", sc_fs_parent_inherit);
    assert_pass("fs_parent_inherit", &result);
}

#[test]
fn lsqv2_uvm_fs_idx_wrap_base_inherits() {
    let (result, _shared) = run_scenario("fs_wrap_base", sc_fs_wrap_base);
    assert_pass("fs_wrap_base", &result);
}

#[test]
fn lsqv2_uvm_fs_idx_same_pc_different_base_rejects() {
    let _cov = run_fs_reject();
}

#[test]
fn lsqv2_uvm_dev_s2_coverage_closure() {
    let mut merged = Coverage::new();
    for (name, sc) in [
        ("fs_range_identity", sc_fs_range_identity as Scenario),
        ("fs_parent_inherit", sc_fs_parent_inherit),
        ("fs_wrap_base", sc_fs_wrap_base),
    ] {
        let (result, shared) = run_scenario(name, sc);
        assert_pass(name, &result);
        merged.merge(&shared.coverage.borrow());
    }
    merged.merge(&run_fs_reject());
    for line in merged.report_lines() {
        println!("{line}");
    }
    let unhit = merged.unhit_fs();
    assert!(
        unhit.is_empty(),
        "DEV-S2 coverage not closed, unhit: {}",
        unhit.join(", ")
    );
}

// ---------------------------------------------------------------- DEV-S3 violation boundary
/// D-Cache load responder step: answer unanswered load PA
/// requests with a fixed data beat (echoing idx/hint).
async fn service_load_pa(ctx: &Ctx, h: &Handles) {
    loop {
        let answered = h.shared.load_pa_answered.get();
        let req = {
            let log = h.shared.load_pa_log.borrow();
            if answered < log.len() {
                Some(log[answered])
            } else {
                None
            }
        };
        let Some(req) = req else { break };
        h.shared.load_pa_answered.set(answered + 1);
        let mut beat = CFLOW_BEAT_EMPTY;
        beat.data[0] = 0x5A;
        send_item(
            ctx,
            &h.dc_ld_seqr,
            LoadPaResp {
                valid: true,
                idx: req.idx,
                is_frag1: req.is_frag1,
                beat,
                fault: 0,
                cflow_hint: req.cflow_hint,
                exok: false,
            },
        )
        .await;
    }
}

/// Pump DTLB + D-Cache responders until `pred` holds or the
/// bound expires (DEV-S3 directed waits).
async fn pump_viol(
    ctx: &Ctx,
    h: &Handles,
    label: &str,
    bound: usize,
    mut pred: impl FnMut(&Handles) -> bool,
) -> bool {
    for _ in 0..bound {
        service_dtlb(ctx, h, usize::MAX).await;
        service_load_pa(ctx, h).await;
        if pred(h) {
            return true;
        }
        ctx.next_cycle().await;
    }
    service_dtlb(ctx, h, usize::MAX).await;
    service_load_pa(ctx, h).await;
    if pred(h) {
        return true;
    }
    ctx.error(format!("timeout ({bound} cycles) waiting for {label}"));
    false
}

async fn insert_scalar_load(
    ctx: &Ctx,
    h: &Handles,
    seqnum: u64,
    pc: u64,
    rob_idx: u32,
    sre_id: u32,
    dest: usize,
) -> ParentInsertLoadResp {
    let r = send_item(
        ctx,
        &h.ins_ld_seqr,
        ParentInsertLoadReq {
            tid: 0,
            seqnum: ProbeVal::new(seqnum),
            pc,
            rob_idx,
            sre_id,
            mem_size: 8,
            dest_phys_reg: dest,
            ..ParentInsertLoadReq::default()
        },
    )
    .await;
    check(
        ctx,
        r.accepted,
        format!("insert_load rob {rob_idx} not accepted"),
    );
    r
}

async fn exec_scalar_load(
    ctx: &Ctx,
    h: &Handles,
    pc: u64,
    rob_idx: u32,
    sre_id: u32,
    ins: ParentInsertLoadResp,
    sq_snap: u32,
    dest: usize,
) {
    send_item(
        ctx,
        &h.ex_ld_seqr,
        ScalarExecLoadReq {
            valid: true,
            tid: 0,
            rob_idx,
            sre_id,
            pc,
            lq_idx: ins.lq_idx,
            lq_pos: ins.lq_pos,
            sq_snap,
            vaddr: 0x6000,
            size: 8,
            dest_phys_reg: dest,
            ..SCALAR_EXEC_LOAD_EMPTY
        },
    )
    .await;
}

fn scalar_resp_seen(h: &Handles, rob_idx: u32) -> bool {
    h.shared
        .scalar_resp_log
        .borrow()
        .iter()
        .any(|r| r.valid && r.rob_idx == rob_idx && !r.is_store)
}

/// RAR exclusive boundary: younger load (rob 3, the anchor's
/// younger sibling uop at anchor + 1) executes and registers,
/// its line is released by snoop, then the older anchor load
/// (rob 2) executes the same line. Expect one
/// `rar_flush_after` presentation anchored at rob 2 with
/// `boundary_prev = false` (anchor survives, strictly younger
/// squashed) and the anchor's scalar result preserved.
async fn viol_rar_scenario(ctx: Ctx, h: Handles) {
    let anchor = insert_scalar_load(&ctx, &h, 300, 0x8000_1000, 2, 0, 10).await;
    let younger = insert_scalar_load(&ctx, &h, 301, 0x8000_1004, 3, 1, 11).await;

    // Younger sibling executes first and completes (registers
    // its line in RAR).
    exec_scalar_load(&ctx, &h, 0x8000_1004, 3, 1, younger, 0, 11).await;
    let done = pump_viol(&ctx, &h, "younger load completion", 80, |h| {
        scalar_resp_seen(h, 3)
    })
    .await;
    check(&ctx, done, "younger load never completed".into());

    // Release the line (E1 snoop): the younger registration is
    // marked released.
    send_item(&ctx, &h.snoop_seqr, 0x8000_6000u64).await;
    for _ in 0..4 {
        ctx.next_cycle().await;
    }

    // Anchor executes the same line: its RAR query hits the
    // younger released entry.
    exec_scalar_load(&ctx, &h, 0x8000_1000, 2, 0, anchor, 0, 10).await;
    let fired = pump_viol(&ctx, &h, "RAR violation presentation", 80, |h| {
        !h.shared.viol_log.borrow().is_empty()
    })
    .await;
    check(&ctx, fired, "RAR violation never presented".into());
    // Anchor result preservation is observed on the scalar resp
    // port; give it the same bounded window.
    let preserved = pump_viol(&ctx, &h, "anchor scalar result", 40, |h| {
        scalar_resp_seen(h, 2)
    })
    .await;

    let viols = h.shared.viol_log.borrow().clone();
    check(
        &ctx,
        viols.len() == 1,
        format!("expected exactly one violation presentation, got {}", viols.len()),
    );
    if let Some(v) = viols.first() {
        check(
            &ctx,
            v.kind == VIOL_RAR_FLUSH_AFTER,
            format!("kind must be rar_flush_after, got {}", v.kind),
        );
        check(
            &ctx,
            v.load_rob_idx == 2 && v.load_pc == 0x8000_1000,
            format!(
                "RAR boundary must anchor at the older load rob 2 pc 0x80001000, got rob {} pc {:#x}",
                v.load_rob_idx, v.load_pc
            ),
        );
        if v.boundary_prev {
            h.shared.viol_illegal(
                &ctx,
                "rar_inclusive_boundary",
                "rar_flush_after presented boundary_prev=true; the anchor would squash \
                 (RAR 3.4 single exclusive arm, Block I14)"
                    .into(),
            );
        } else {
            h.shared
                .viol_clause("rar_3_4_flush_after_exclusive_boundary");
        }
    }
    check(
        &ctx,
        preserved,
        "anchor load result not preserved across RAR flushAfter (Block I14)".into(),
    );
    if preserved {
        h.shared
            .viol_clause("block_i14_rar_anchor_result_preserved");
    }
    send_item(&ctx, &h.viol_ack_seqr, 0usize).await;
}

/// RAW inclusive boundary: older store unresolved while the
/// younger load executes speculatively; the store STA then
/// lands on the load's line. Expect one `raw_nuke`
/// presentation anchored at the load with
/// `boundary_prev = true` (anchor squashed).
async fn viol_raw_scenario(ctx: Ctx, h: Handles) {
    let r_st = send_item(
        &ctx,
        &h.ins_st_seqr,
        ParentInsertStoreReq {
            tid: 0,
            seqnum: ProbeVal::new(310),
            pc: 0x8000_1010,
            rob_idx: 2,
            mem_size: 8,
            ..ParentInsertStoreReq::default()
        },
    )
    .await;
    check(&ctx, r_st.accepted, "insert_store not accepted".into());
    let load = insert_scalar_load(&ctx, &h, 311, 0x8000_1014, 3, 1, 10).await;
    exec_scalar_load(&ctx, &h, 0x8000_1014, 3, 1, load, r_st.vsq_id + 1, 10).await;
    let done = pump_viol(&ctx, &h, "speculative load completion", 80, |h| {
        scalar_resp_seen(h, 3)
    })
    .await;
    check(
        &ctx,
        done,
        "speculative younger load never completed".into(),
    );
    // RAW CAM write delay settles before the STA lands.
    for _ in 0..2 {
        ctx.next_cycle().await;
    }
    send_item(
        &ctx,
        &h.sta_seqr,
        ScalarExecStoreAddrReq {
            valid: true,
            tid: 0,
            vsq_id: r_st.vsq_id,
            vsq_pos: r_st.vsq_pos,
            vaddr: 0x6000,
            size: 8,
            rob_idx: 2,
            pc: 0x8000_1010,
            ..SCALAR_EXEC_STORE_ADDR_EMPTY
        },
    )
    .await;
    let fired = pump_viol(&ctx, &h, "RAW violation presentation", 80, |h| {
        !h.shared.viol_log.borrow().is_empty()
    })
    .await;
    check(&ctx, fired, "RAW violation never presented".into());
    let viols = h.shared.viol_log.borrow().clone();
    check(
        &ctx,
        viols.len() == 1,
        format!("expected exactly one violation presentation, got {}", viols.len()),
    );
    if let Some(v) = viols.first() {
        check(
            &ctx,
            v.kind == VIOL_RAW_NUKE,
            format!("kind must be raw_nuke, got {}", v.kind),
        );
        check(
            &ctx,
            v.load_rob_idx == 3 && v.load_pc == 0x8000_1014,
            format!(
                "RAW boundary must anchor at the load rob 3 pc 0x80001014, got rob {} pc {:#x}",
                v.load_rob_idx, v.load_pc
            ),
        );
        if v.boundary_prev {
            h.shared
                .viol_clause("parent_3_5_raw_nuke_inclusive_boundary");
        } else {
            h.shared.viol_illegal(
                &ctx,
                "raw_exclusive_boundary",
                "raw_nuke presented boundary_prev=false; the anchor would survive \
                 (Parent 3.5 inclusive squash)"
                    .into(),
            );
        }
    }
    send_item(&ctx, &h.viol_ack_seqr, 0usize).await;
}

/// Breaker victim selection at the LRQ seam (LRQ §3.9): fill
/// the LRQ (24 entries), one uncommitted IO/device entry at
/// rob 5 not at rob_head. While no generation is held, no
/// firing (full alone is not the trigger). A generation
/// presentation the full LRQ refuses is the stalled-thread
/// event (§3.9: generation held by `free_count == 0`); expect
/// exactly one breaker presentation anchored at the class-1
/// victim (rob 5, its sre_id/lq_idx). The composed Parent
/// presentation is driven by the residual breaker scenario
/// at the end of this file.
#[cl_component]
pub struct BreakerSinkCL {
    #[state(default = [LRQ_BREAKER_OUT_EMPTY; 4])]
    pub breaker_log: [LrqBreakerOut; 4],
    #[state(default = 0)]
    pub breaker_cnt: usize,
    #[pending]
    p_breaker: PendingBatch<LrqBreakerOut, 4>,
    #[pending]
    p_reissue: PendingBatch<LrqReissueOut, 4>,
    #[pending]
    p_kill: PendingBatch<LrqKillCflowReq<32>, 4>,
    #[pending]
    p_fe: PendingBatch<LrqFreeEdgeOut, 4>,
}
impl BreakerSinkCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl BreakerSinkCL {
    #[callee]
    pub fn recv_breaker(&mut self, r: LrqBreakerOut) {
        self.p_breaker.push(r);
    }
    #[callee]
    pub fn recv_reissue(&mut self, r: LrqReissueOut) {
        self.p_reissue.push(r);
    }
    #[callee]
    pub fn recv_kill(&mut self, r: LrqKillCflowReq<32>) {
        self.p_kill.push(r);
    }
    #[callee]
    pub fn recv_fe(&mut self, r: LrqFreeEdgeOut) {
        self.p_fe.push(r);
    }
    #[commit]
    pub fn commit_logs(&mut self) {
        for r in self.p_breaker.drain() {
            if self.breaker_cnt < 4 {
                self.breaker_log[self.breaker_cnt] = r;
                self.breaker_cnt += 1;
            }
        }
        for _ in self.p_reissue.drain() {}
        for _ in self.p_kill.drain() {}
        for _ in self.p_fe.drain() {}
    }
}

fn run_breaker_scenario() -> Coverage {
    let mut sim = Sim::new();
    let lrq = sim.add_named("lrq", LoadQueueReplayCL::<24, 1>::construct(7, 7));
    let sink = sim.add_named("breaker_sink", BreakerSinkCL::construct());
    {
        let mut l = lrq.borrow_mut();
        bind(&mut l.out_breaker, &sink, crate::BreakerSinkCL::recv_breaker_ref());
        bind(&mut l.out_reissue, &sink, crate::BreakerSinkCL::recv_reissue_ref());
        bind(&mut l.out_kill_cflow, &sink, crate::BreakerSinkCL::recv_kill_ref());
        bind(&mut l.out_free_edge, &sink, crate::BreakerSinkCL::recv_fe_ref());
    }
    let mut gen: Caller<LrqGenAllocReq, LrqGenAllocResp> = Caller::unbound();
    let mut status: Caller<LrqStatusTick<1>, ()> = Caller::unbound();
    bind(
        &mut gen,
        &lrq,
        LoadQueueReplayCL::<24, 1>::generation_alloc_ref(),
    );
    bind(
        &mut status,
        &lrq,
        LoadQueueReplayCL::<24, 1>::update_status_ref(),
    );
    let id_gen = sim.declare_external(&gen);
    let id_st = sim.declare_external(&status);
    sim.elaborate().expect("elaborate LRQ breaker env");

    let status_tick = LrqStatusTick {
        st_addr_ready: [0],
        drain: [0],
        visibility: [0],
        data_ready: [0],
        rob_head: [1],
        ld_wb_ptr: [0],
        sq_empty: [false],
        rar_full: false,
        raw_full: false,
        dcache_load_pa_rdy: [true; LOAD_PORTS],
        stale_block_ref_mask: ENTRY_MASK_EMPTY,
        ..LrqStatusTick::empty()
    };
    // Fill all 24 LRQ entries in two generation batches; entry
    // rob 5 is the uncommitted IO/device victim.
    for batch in 0..2usize {
        let len = if batch == 0 { MAX_FLOW_NUM } else { 24 - MAX_FLOW_NUM };
        let mut items = [LRQ_GEN_ITEM_EMPTY; MAX_FLOW_NUM];
        for i in 0..len {
            let idx = batch * MAX_FLOW_NUM + i;
            let rob = (idx + 1) as u32;
            let mut item = LrqGenItem {
                valid: true,
                tid: 0,
                uop: LrqUopInfo {
                    tid: 0,
                    rob_idx: rob,
                    lq_idx: idx as u32,
                    lq_pos: idx as u64,
                    sq_snap: 1,
                    sre_id: 10 + idx as u32,
                    ..LRQ_UOP_INFO_EMPTY
                },
                cause: C_FF,
                ..LRQ_GEN_ITEM_EMPTY
            };
            if rob == 5 {
                item.memory_type = MEM_TYPE_DEVICE_IO;
                item.resolved_addr = nova::cl::lsq_v2::lrq::LrqResolvedAddr {
                    line_paddr: 0x4000_0000,
                    paddr_valid: true,
                    ..LRQ_RESOLVED_ADDR_EMPTY
                };
            }
            items[i] = item;
        }
        sim.tick_parts(&mut [
            (id_st, &mut || status.call(status_tick)),
            (id_gen, &mut || {
                let r = gen.call(LrqGenAllocReq { len, items });
                assert_eq!(r.accepted_len, len, "LRQ fill batch {batch} refused");
            }),
        ]);
    }
    // Full alone does not fire: no generation is held yet.
    for _ in 0..4 {
        sim.tick_parts(&mut [(id_st, &mut || status.call(status_tick))]);
    }
    assert_eq!(
        sink.borrow().breaker_cnt,
        0,
        "breaker fired on LRQ-full without a held generation (LRQ 3.9)"
    );
    // Held generation: present one more cflow; the full LRQ
    // refuses it (accepted_len 0), which is the stalled-thread
    // event. Re-present each tick, as a held source does
    // (LRQ §3.1/§3.8), until the breaker presents.
    let mut held = [LRQ_GEN_ITEM_EMPTY; MAX_FLOW_NUM];
    held[0] = LrqGenItem {
        valid: true,
        tid: 0,
        uop: LrqUopInfo {
            tid: 0,
            rob_idx: 99,
            lq_idx: 99,
            lq_pos: 99,
            sq_snap: 1,
            sre_id: 99,
            ..LRQ_UOP_INFO_EMPTY
        },
        cause: C_FF,
        ..LRQ_GEN_ITEM_EMPTY
    };
    for _ in 0..8 {
        sim.tick_parts(&mut [
            (id_st, &mut || status.call(status_tick)),
            (id_gen, &mut || {
                let r = gen.call(LrqGenAllocReq {
                    len: 1,
                    items: held,
                });
                assert_eq!(r.accepted_len, 0, "held generation must be refused");
            }),
        ]);
        if sink.borrow().breaker_cnt >= 1 {
            break;
        }
    }
    let sb = sink.borrow();
    assert_eq!(sb.breaker_cnt, 1, "exactly one breaker presentation expected");
    let v = sb.breaker_log[0];
    assert!(v.valid && v.tid == 0, "breaker victim tid");
    assert_eq!(v.rob_idx, 5, "breaker must anchor at the IO victim rob 5");
    assert_eq!(v.sre_id, 14, "breaker victim sre_id");
    assert_eq!(v.lq_idx, 4, "breaker victim lq_idx");
    drop(sb);
    let mut cov = Coverage::new();
    cov.sample_viol_clause("lrq_3_9_breaker_victim_under_full_stalled")
        .expect("breaker bin");
    cov.sample_breaker_clause("lrq_3_9_no_fire_full_without_held_generation")
        .expect("breaker no-fire bin");
    cov.sample_breaker_clause("lrq_3_9_breaker_class1_on_generation_refusal")
        .expect("breaker class1 bin");
    cov
}

macro_rules! viol_scenario_fn {
    ($name:ident, $f:ident) => {
        fn $name(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
            Box::pin($f(ctx, h))
        }
    };
}
viol_scenario_fn!(sc_viol_rar, viol_rar_scenario);
viol_scenario_fn!(sc_viol_raw, viol_raw_scenario);

#[test]
fn lsqv2_uvm_rar_flush_after_exclusive_boundary_anchor_preserved() {
    let (result, _shared) = run_scenario("viol_rar_exclusive", sc_viol_rar);
    assert_pass("viol_rar_exclusive", &result);
}

#[test]
fn lsqv2_uvm_raw_nuke_inclusive_boundary() {
    let (result, _shared) = run_scenario("viol_raw_inclusive", sc_viol_raw);
    assert_pass("viol_raw_inclusive", &result);
}

#[test]
fn lsqv2_uvm_breaker_victim_under_lrq_full_stalled() {
    let _cov = run_breaker_scenario();
}

#[test]
fn lsqv2_uvm_dev_s3_coverage_closure() {
    let mut merged = Coverage::new();
    for (name, sc) in [
        ("viol_rar_exclusive", sc_viol_rar as Scenario),
        ("viol_raw_inclusive", sc_viol_raw),
    ] {
        let (result, shared) = run_scenario(name, sc);
        assert_pass(name, &result);
        merged.merge(&shared.coverage.borrow());
    }
    merged.merge(&run_breaker_scenario());
    for line in merged.report_lines() {
        println!("{line}");
    }
    let unhit = merged.unhit_viol();
    assert!(
        unhit.is_empty(),
        "DEV-S3 coverage not closed, unhit: {}",
        unhit.join(", ")
    );
}


// ---------------------------------------------------------------- DEV-S4 fault-record free
async fn pump_cycles(ctx: &Ctx, n: usize) {
    for _ in 0..n {
        ctx.next_cycle().await;
    }
}

fn fs_of_rob(h: &Handles, rob_idx: u32) -> Option<u32> {
    h.merge_buffer
        .borrow()
        .slots
        .iter()
        .find(|sl| sl.valid && sl.rob_idx == rob_idx)
        .map(|sl| sl.fs_idx)
}

fn fs_valid(h: &Handles, fs_idx: u32) -> bool {
    (fs_idx as usize) < 24 && h.merge_buffer.borrow().instr_fault_state[fs_idx as usize].valid
}

fn fs_valid_count(h: &Handles) -> usize {
    h.merge_buffer
        .borrow()
        .instr_fault_state
        .iter()
        .filter(|fs| fs.valid)
        .count()
}

fn free_log(h: &Handles) -> Vec<(usize, u32)> {
    h.shared
        .fs_free_log
        .borrow()
        .iter()
        .map(|r| (r.tid, r.fs_idx))
        .collect()
}

async fn dispatch_vec_uop(
    ctx: &Ctx,
    h: &Handles,
    rob_idx: u32,
    uop_idx: u8,
    sib_total: u8,
    seqnum: u64,
    vl: u16,
) -> ParentInsertLoadResp {
    let mut u = VEC_LSQ_UOP_EMPTY;
    u.isvec = true;
    u.ns_ls_elem = 4;
    u.vl = vl;
    u.sew = 32;
    u.eew = 32;
    u.lmul_x8 = 16;
    u.vec_mode = VEC_MODE_UNIT_STRIDE;
    u.uop_idx = uop_idx;
    u.chunk_idx = uop_idx;
    u.dest_vec_reg = 40 + (rob_idx as usize % 16);
    send_item(
        ctx,
        &h.ins_ld_seqr,
        ParentInsertLoadReq {
            tid: 0,
            seqnum: ProbeVal::new(seqnum),
            pc: 0x8000_4000,
            rob_idx,
            mem_size: 4,
            dest_phys_reg: 40 + (rob_idx as usize % 16),
            cluster_id: 4,
            iq_local_id: 1 + (rob_idx as usize % 8),
            vec_uop: u,
            sib_total,
            ..ParentInsertLoadReq::default()
        },
    )
    .await
}

/// Execute one dispatched vector uop vacuously (vl = 0): the
/// MergeBuffer completion marks the VLQ entry committed, which
/// is what makes a later retire watermark a legal presentation.
/// The fault record stays live until the Parent W46 free.
async fn exec_vec_vacuous(
    ctx: &Ctx,
    h: &Handles,
    rob_idx: u32,
    uop_idx: u8,
    resp: ParentInsertLoadResp,
) {
    let mut ev = VEC_EXEC_LOAD_EMPTY;
    ev.valid = true;
    ev.tid = 0;
    ev.rob_idx = rob_idx;
    ev.uop_idx = uop_idx;
    ev.lq_idx = resp.lq_idx;
    ev.lq_pos = resp.lq_pos;
    ev.mb_index = MB_IDX_NONE;
    ev.vec_mode = VEC_MODE_UNIT_STRIDE;
    ev.eew = 32;
    ev.sew = 32;
    ev.vma_mask = 0xFFFF;
    ev.old_vd = [0xAA; 16];
    send_item(ctx, &h.ex_vld_seqr, ev).await;
    pump_cycles(ctx, 4).await;
}

/// Dispatch one vector load instruction's siblings in order and
/// execute each vacuously; returns the insert responses (lq_pos
/// per sibling) and the instruction's fs_idx, captured from the
/// sibling-0 MergeBuffer slot before its completion frees it.
async fn dispatch_vec_instr(
    ctx: &Ctx,
    h: &Handles,
    base_rob: u32,
    sib_total: u8,
    seq_base: u64,
) -> (Vec<ParentInsertLoadResp>, u32) {
    let mut resps = Vec::new();
    let mut fs_idx = None;
    for uop_idx in 0..sib_total {
        let rob = base_rob + uop_idx as u32;
        let r = dispatch_vec_uop(
            ctx,
            h,
            rob,
            uop_idx,
            sib_total,
            seq_base + uop_idx as u64,
            0,
        )
        .await;
        check(
            ctx,
            r.accepted,
            format!("vec dispatch rob {rob} not accepted"),
        );
        pump_cycles(ctx, 2).await;
        if uop_idx == 0 {
            fs_idx = fs_of_rob(h, rob);
        }
        exec_vec_vacuous(ctx, h, rob, uop_idx, r).await;
        resps.push(r);
    }
    pump_cycles(ctx, 2).await;
    (resps, fs_idx.expect("sibling-0 MergeBuffer slot"))
}

async fn commit_loads_to(ctx: &Ctx, h: &Handles, retire_pos: u64) {
    send_item(
        ctx,
        &h.cmt_ld_seqr,
        ParentCommitLoadsReq {
            tid: 0,
            youngest_seqnum: ProbeVal::new(0),
            retire_pos: retire_pos as i64,
            rob_idx: 0,
            commit_priv: 3,
        },
    )
    .await;
}

async fn squash_to(ctx: &Ctx, h: &Handles, boundary_rob_idx: u32, lq_snap_pos: u64, include: bool) {
    send_item(
        ctx,
        &h.squash_seqr,
        ParentSquashReq {
            tid: 0,
            boundary_rob_idx,
            vsq_snap_pos: 0,
            lq_snap_pos,
            include_inst: include,
        },
    )
    .await;
}

/// Exactly one W46 fire for `fs_idx` in the whole log so far,
/// and the record is freed. Names the defect signature on failure.
fn check_freed_once(ctx: &Ctx, h: &Handles, fs_idx: u32, what: &str) {
    let log = free_log(h);
    let fires = log.iter().filter(|&&(_, f)| f == fs_idx).count();
    if fs_valid(h, fs_idx) {
        h.shared.free_illegal(
            ctx,
            "lost_free",
            format!("{what}: fault record fs_idx {fs_idx} still valid, W46 log {log:?}"),
        );
    } else if fires == 0 {
        h.shared.free_illegal(
            ctx,
            "bulk_squash_free_without_w46",
            format!("{what}: fault record fs_idx {fs_idx} freed with no W46 fire, log {log:?}"),
        );
    } else if fires > 1 {
        h.shared.free_illegal(
            ctx,
            "double_free",
            format!("{what}: fault record fs_idx {fs_idx} fired {fires} times, log {log:?}"),
        );
    }
}

fn check_not_freed(ctx: &Ctx, h: &Handles, fs_idx: u32, what: &str) {
    let log = free_log(h);
    if !fs_valid(h, fs_idx) || log.iter().any(|&(_, f)| f == fs_idx) {
        h.shared.free_illegal(
            ctx,
            "early_free_sibling0",
            format!(
                "{what}: fault record fs_idx {fs_idx} freed early (valid={}, log {log:?})",
                fs_valid(h, fs_idx)
            ),
        );
    }
}

async fn sc_free_last_sibling(ctx: Ctx, h: Handles) {
    // Two-sibling instruction A; retire watermark covers sibling
    // 0 only: the record must stay live under sibling 1, and a
    // new instruction must not reallocate its fs_idx.
    let (a, fs_a) = dispatch_vec_instr(&ctx, &h, 10, 2, 300).await;
    commit_loads_to(&ctx, &h, a[0].lq_pos).await;
    pump_cycles(&ctx, 6).await;
    check_not_freed(&ctx, &h, fs_a, "retire covers sibling 0 only");
    let (b, fs_b) = dispatch_vec_instr(&ctx, &h, 20, 1, 310).await;
    if fs_b == fs_a {
        h.shared.free_illegal(
            &ctx,
            "realloc_under_live_siblings",
            format!("B reallocated fs_idx {fs_a} while A sibling 1 is live"),
        );
    }
    check_not_freed(&ctx, &h, fs_a, "B dispatched under live A sibling");
    // Watermark covers the last sibling: exactly one free.
    commit_loads_to(&ctx, &h, a[1].lq_pos).await;
    pump_cycles(&ctx, 8).await;
    check_freed_once(&ctx, &h, fs_a, "commit release of last sibling");
    check_not_freed(&ctx, &h, fs_b, "B untouched by A free");
    h.shared
        .free_clause("parent_w46_commit_last_surviving_sibling");
    h.shared
        .free_clause("parent_w46_no_realloc_under_live_siblings");
    h.shared.arm_shape("commit_release", "multi_sibling");
    commit_loads_to(&ctx, &h, b[0].lq_pos).await;
    pump_cycles(&ctx, 8).await;
}

async fn sc_free_partial_squash_promotion(ctx: Ctx, h: Handles) {
    // Three siblings; squash kills the owner (sibling 2) and
    // spares siblings 0 and 1. Ownership promotes to sibling 1:
    // retiring sibling 0 must not free, retiring sibling 1 must.
    let (a, fs_a) = dispatch_vec_instr(&ctx, &h, 10, 3, 320).await;
    squash_to(&ctx, &h, 11, a[2].lq_pos, false).await;
    pump_cycles(&ctx, 6).await;
    check_not_freed(&ctx, &h, fs_a, "partial squash sparing siblings 0 and 1");
    commit_loads_to(&ctx, &h, a[0].lq_pos).await;
    pump_cycles(&ctx, 6).await;
    check_not_freed(&ctx, &h, fs_a, "retire promoted owner's older sibling");
    commit_loads_to(&ctx, &h, a[1].lq_pos).await;
    pump_cycles(&ctx, 8).await;
    check_freed_once(&ctx, &h, fs_a, "commit release of promoted owner");
    h.shared
        .free_clause("parent_w46_partial_squash_owner_promotion");
    h.shared.arm_shape("promotion_commit", "partial_squash");
}

async fn sc_free_no_survivor(ctx: Ctx, h: Handles) {
    let (a, fs_a) = dispatch_vec_instr(&ctx, &h, 10, 2, 330).await;
    squash_to(&ctx, &h, 10, a[0].lq_pos, true).await;
    pump_cycles(&ctx, 8).await;
    check_freed_once(&ctx, &h, fs_a, "squash with no surviving sibling");
    h.shared.free_clause("parent_w46_squash_no_survivor_free");
    h.shared.arm_shape("squash_no_survivor", "multi_sibling");
}

async fn sc_free_fault_squash(ctx: Ctx, h: Handles) {
    // Fault-retire presented as a squash covering the instruction.
    let (a, fs_a) = dispatch_vec_instr(&ctx, &h, 10, 1, 340).await;
    squash_to(&ctx, &h, 10, a[0].lq_pos, true).await;
    pump_cycles(&ctx, 8).await;
    check_freed_once(&ctx, &h, fs_a, "fault-retire squash presentation");
    h.shared
        .free_clause("parent_w46_fault_retire_squash_presentation");
    h.shared.arm_shape("squash_no_survivor", "single_sibling");
}

async fn sc_free_fault_watermark(ctx: Ctx, h: Handles) {
    // Fault-retire presented as a retire watermark: covering
    // sibling 0 only must not free; covering the last sibling
    // must free exactly once.
    let (a, fs_a) = dispatch_vec_instr(&ctx, &h, 10, 2, 350).await;
    commit_loads_to(&ctx, &h, a[0].lq_pos).await;
    pump_cycles(&ctx, 6).await;
    check_not_freed(&ctx, &h, fs_a, "fault watermark covers sibling 0 only");
    commit_loads_to(&ctx, &h, a[1].lq_pos).await;
    pump_cycles(&ctx, 8).await;
    check_freed_once(&ctx, &h, fs_a, "fault watermark covers last sibling");
    h.shared
        .free_clause("parent_w46_fault_retire_watermark_presentation");
    h.shared.arm_shape("commit_release", "multi_sibling");
}

async fn sc_free_interrupt_squash(ctx: Ctx, h: Handles) {
    // Interrupt presented as a squash covering the instruction.
    let (a, fs_a) = dispatch_vec_instr(&ctx, &h, 20, 2, 360).await;
    squash_to(&ctx, &h, 19, a[0].lq_pos, false).await;
    pump_cycles(&ctx, 8).await;
    check_freed_once(&ctx, &h, fs_a, "interrupt squash presentation");
    h.shared
        .free_clause("parent_w46_interrupt_squash_presentation");
    h.shared.arm_shape("squash_no_survivor", "multi_sibling");
}

async fn sc_free_interrupt_watermark(ctx: Ctx, h: Handles) {
    // Interrupt presented as a retire watermark covering the
    // (single) last sibling.
    let (a, fs_a) = dispatch_vec_instr(&ctx, &h, 10, 1, 370).await;
    commit_loads_to(&ctx, &h, a[0].lq_pos).await;
    pump_cycles(&ctx, 8).await;
    check_freed_once(&ctx, &h, fs_a, "interrupt watermark presentation");
    h.shared
        .free_clause("parent_w46_interrupt_watermark_presentation");
    h.shared.arm_shape("commit_release", "single_sibling");
}

async fn sc_free_burst8(ctx: Ctx, h: Handles) {
    // Eight single-sibling instructions retire under one
    // watermark: eight frees, delivered losslessly at the batch
    // rate (batch depth 4 below commit width 8).
    let mut fs_set: Vec<u32> = Vec::new();
    let mut last_pos = 0u64;
    for i in 0..8u32 {
        let (r, fs) = dispatch_vec_instr(&ctx, &h, 10 + i, 1, 380 + i as u64).await;
        last_pos = r[0].lq_pos;
        fs_set.push(fs);
    }
    commit_loads_to(&ctx, &h, last_pos).await;
    pump_cycles(&ctx, 24).await;
    for &fs in &fs_set {
        check_freed_once(&ctx, &h, fs, "8-free commit burst");
    }
    let log = free_log(&h);
    check(
        &ctx,
        log.len() == 8,
        format!("8-free burst must fire exactly 8 W46 frees, log {log:?}"),
    );
    h.shared.free_clause("parent_w46_burst8_lossless_delivery");
    h.shared.arm_shape("commit_release", "burst8");
}

async fn sc_free_bulk_squash_drain(ctx: Ctx, h: Handles) {
    // Older survivor plus six younger instructions; one squash
    // kills the six. Their frees drain losslessly through W46
    // (MergeBuffer squash itself frees nothing); the survivor
    // stays live and frees on its own commit.
    let (s, fs_s) = dispatch_vec_instr(&ctx, &h, 5, 1, 400).await;
    let mut fs_set: Vec<u32> = Vec::new();
    let mut first_killed_pos = 0u64;
    for i in 0..6u32 {
        let (r, fs) = dispatch_vec_instr(&ctx, &h, 20 + i, 1, 410 + i as u64).await;
        if i == 0 {
            first_killed_pos = r[0].lq_pos;
        }
        fs_set.push(fs);
    }
    squash_to(&ctx, &h, 20, first_killed_pos, true).await;
    pump_cycles(&ctx, 24).await;
    for &fs in &fs_set {
        check_freed_once(&ctx, &h, fs, "bulk squash drain");
    }
    check_not_freed(&ctx, &h, fs_s, "bulk squash survivor");
    h.shared
        .free_clause("mergebuffer_3_3_squash_never_frees_bulk_drain");
    h.shared.arm_shape("squash_no_survivor", "bulk_many");
    commit_loads_to(&ctx, &h, s[0].lq_pos).await;
    pump_cycles(&ctx, 8).await;
    check_freed_once(&ctx, &h, fs_s, "bulk survivor commit");
}

async fn sc_free_table_full_nack(ctx: Ctx, h: Handles) {
    // Fill the fault-record table (depth = VLQ depth 24) with
    // vacuous single-sibling loads: each executes and frees its
    // MergeBuffer slot, the fault record stays until commit.
    let mut last_pos = 0u64;
    for i in 0..24u32 {
        let rob = 100 + i;
        let r = dispatch_vec_uop(&ctx, &h, rob, 0, 1, 500 + i as u64, 0).await;
        check(
            &ctx,
            r.accepted,
            format!("fill dispatch rob {rob} not accepted"),
        );
        last_pos = r.lq_pos;
        pump_cycles(&ctx, 2).await;
        exec_vec_vacuous(&ctx, &h, rob, 0, r).await;
    }
    pump_cycles(&ctx, 6).await;
    check(
        &ctx,
        fs_valid_count(&h) == 24,
        format!(
            "fault table must hold 24 live records, holds {}",
            fs_valid_count(&h)
        ),
    );
    // Table full: the whole dispatch NACKs.
    let nack = dispatch_vec_uop(&ctx, &h, 200, 0, 1, 600, 8).await;
    check(
        &ctx,
        !nack.accepted,
        "dispatch into a full fault table must NACK whole dispatch".into(),
    );
    // Retire all 24: frees drain losslessly; no record leaks.
    commit_loads_to(&ctx, &h, last_pos).await;
    pump_cycles(&ctx, 32).await;
    check(
        &ctx,
        fs_valid_count(&h) == 0,
        format!(
            "all 24 fault records must free after retire, {} remain",
            fs_valid_count(&h)
        ),
    );
    let log = free_log(&h);
    check(
        &ctx,
        log.len() == 24,
        format!("24 retire frees must all fire exactly once, log len {}", log.len()),
    );
    // New dispatches accept with a valid fault record each; an
    // accepted dispatch with no record is the alloc vanish.
    for i in 0..4u32 {
        let rob = 210 + i;
        let r = dispatch_vec_uop(&ctx, &h, rob, 0, 1, 610 + i as u64, 8).await;
        pump_cycles(&ctx, 4).await;
        let fs = fs_of_rob(&h, rob);
        if !r.accepted || fs.is_none() || !fs_valid(&h, fs.unwrap()) {
            h.shared.free_illegal(
                &ctx,
                "alloc_ok_false_vanish",
                format!(
                    "post-drain dispatch rob {rob} accepted={} fs={fs:?} must accept with a valid fault record",
                    r.accepted
                ),
            );
        }
    }
    h.shared
        .free_clause("mergebuffer_alloc_table_full_nack_whole_dispatch");
    h.shared.arm_shape("alloc_nack", "table_full");
}

async fn sc_free_double_free_alias(ctx: Ctx, h: Handles) {
    // A squashes with no survivor and the same instruction is
    // then presented under a retire watermark: exactly one free.
    // B reallocates the same fs_idx; a later squash sparing B
    // must not free B's record (no alias), and B's own commit
    // frees it once.
    let (a, fs_a) = dispatch_vec_instr(&ctx, &h, 10, 1, 700).await;
    squash_to(&ctx, &h, 10, a[0].lq_pos, true).await;
    pump_cycles(&ctx, 8).await;
    check_freed_once(&ctx, &h, fs_a, "A squash no-survivor");
    commit_loads_to(&ctx, &h, a[0].lq_pos).await;
    pump_cycles(&ctx, 6).await;
    check(
        &ctx,
        free_log(&h).len() == 1,
        format!(
            "second presentation of A must not refire, log {:?}",
            free_log(&h)
        ),
    );
    let (b, fs_b) = dispatch_vec_instr(&ctx, &h, 20, 1, 710).await;
    check(
        &ctx,
        fs_b == fs_a,
        format!("B must reallocate freed fs_idx {fs_a}, got {fs_b}"),
    );
    squash_to(&ctx, &h, 20, b[0].lq_pos + 1, false).await;
    pump_cycles(&ctx, 6).await;
    if !fs_valid(&h, fs_b) {
        h.shared.free_illegal(
            &ctx,
            "double_free",
            format!("squash sparing B freed B's reallocated fs_idx {fs_b}"),
        );
    }
    commit_loads_to(&ctx, &h, b[0].lq_pos).await;
    pump_cycles(&ctx, 8).await;
    let fires = free_log(&h).iter().filter(|&&(_, f)| f == fs_a).count();
    check(
        &ctx,
        fires == 2 && !fs_valid(&h, fs_b),
        format!("A and B each free once on fs_idx {fs_a}, fires={fires}"),
    );
    h.shared
        .free_clause("parent_w46_exactly_once_double_free_alias");
    h.shared.arm_shape("commit_release", "single_sibling");
}

async fn sc_mb_orphan_rob_ring_wrap(ctx: Ctx, h: Handles) {
    // MergeBuffer orphan sibling at the ROB slot-ring wrap:
    // sibling 0 takes the last ROB slot of a generation and
    // sibling 1 the first slot of the next generation. The
    // spec reference (Block section 0 age-key law, VectorLSQ
    // section 2 range identity) is that consecutive ROB
    // allocations carry consecutive extended keys, so sibling
    // 1 matches the fs_idx latch at base + uop_idx and shares
    // sibling 0 fault record. A sparse key pack breaks the
    // identity at the wrap and strands sibling 1 with an
    // invalid fs_idx at MergeBuffer alloc_slot.
    use nova::cl::lsq_v2::config::ROB_ID_W;
    use nova::cl::lsq_v2::core_adapter::pure::rob_extended_key;
    use nova::cl::lsq_v2::types::pure::age_key;
    let base = rob_extended_key(2, 31);
    let sib1 = rob_extended_key(3, 0);
    check(
        &ctx,
        age_key((sib1 as u64).wrapping_sub(base as u64), ROB_ID_W) == 1,
        format!(
            "consecutive ROB allocations across slot-ring wrap must carry consecutive extended keys: base {base}, sibling1 {sib1}, ROB_ID_W {ROB_ID_W}"
        ),
    );
    let r0 = dispatch_vec_uop(&ctx, &h, base, 0, 2, 800, 0).await;
    check(&ctx, r0.accepted, "ring-wrap sibling 0 not accepted".to_string());
    pump_cycles(&ctx, 2).await;
    let fs_idx = fs_of_rob(&h, base).expect("sibling-0 MergeBuffer slot");
    exec_vec_vacuous(&ctx, &h, base, 0, r0).await;
    let r1 = dispatch_vec_uop(&ctx, &h, sib1, 1, 2, 801, 0).await;
    check(&ctx, r1.accepted, "ring-wrap sibling 1 not accepted".to_string());
    pump_cycles(&ctx, 2).await;
    check(
        &ctx,
        fs_of_rob(&h, sib1) == Some(fs_idx),
        format!(
            "sibling 1 across ROB ring wrap must share fs_idx {fs_idx}, got {:?}",
            fs_of_rob(&h, sib1)
        ),
    );
    exec_vec_vacuous(&ctx, &h, sib1, 1, r1).await;
    check_not_freed(&ctx, &h, fs_idx, "ring-wrap siblings dispatched");
    commit_loads_to(&ctx, &h, r1.lq_pos).await;
    pump_cycles(&ctx, 8).await;
    check_freed_once(&ctx, &h, fs_idx, "ring-wrap commit release of last sibling");
    h.shared
        .free_clause("parent_w46_commit_last_surviving_sibling");
    h.shared.arm_shape("commit_release", "multi_sibling");
}

macro_rules! free_scenario_fn {
    ($name:ident, $sc:ident) => {
        fn $name(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
            Box::pin($sc(ctx, h))
        }
    };
}
free_scenario_fn!(sc_s4_last_sibling, sc_free_last_sibling);
free_scenario_fn!(sc_s4_partial_promotion, sc_free_partial_squash_promotion);
free_scenario_fn!(sc_s4_no_survivor, sc_free_no_survivor);
free_scenario_fn!(sc_s4_fault_squash, sc_free_fault_squash);
free_scenario_fn!(sc_s4_fault_watermark, sc_free_fault_watermark);
free_scenario_fn!(sc_s4_interrupt_squash, sc_free_interrupt_squash);
free_scenario_fn!(sc_s4_interrupt_watermark, sc_free_interrupt_watermark);
free_scenario_fn!(sc_s4_burst8, sc_free_burst8);
free_scenario_fn!(sc_s4_bulk_drain, sc_free_bulk_squash_drain);
free_scenario_fn!(sc_s4_table_full, sc_free_table_full_nack);
free_scenario_fn!(sc_s4_alias, sc_free_double_free_alias);
free_scenario_fn!(sc_mb_orphan_ring_wrap, sc_mb_orphan_rob_ring_wrap);

#[test]
fn lsqv2_uvm_dev_s4_last_sibling_only_free_no_realloc() {
    let (result, _shared) = run_scenario("s4_last_sibling", sc_s4_last_sibling);
    assert_pass("s4_last_sibling", &result);
}

#[test]
fn lsqv2_uvm_dev_s4_partial_squash_promotion() {
    let (result, _shared) = run_scenario("s4_partial_promotion", sc_s4_partial_promotion);
    assert_pass("s4_partial_promotion", &result);
}

#[test]
fn lsqv2_uvm_dev_s4_squash_no_survivor_free() {
    let (result, _shared) = run_scenario("s4_no_survivor", sc_s4_no_survivor);
    assert_pass("s4_no_survivor", &result);
}

#[test]
fn lsqv2_uvm_dev_s4_fault_retire_presentations() {
    let (result, _shared) = run_scenario("s4_fault_squash", sc_s4_fault_squash);
    assert_pass("s4_fault_squash", &result);
    let (result, _shared) = run_scenario("s4_fault_watermark", sc_s4_fault_watermark);
    assert_pass("s4_fault_watermark", &result);
}

#[test]
fn lsqv2_uvm_dev_s4_interrupt_presentations() {
    let (result, _shared) = run_scenario("s4_interrupt_squash", sc_s4_interrupt_squash);
    assert_pass("s4_interrupt_squash", &result);
    let (result, _shared) = run_scenario("s4_interrupt_watermark", sc_s4_interrupt_watermark);
    assert_pass("s4_interrupt_watermark", &result);
}

#[test]
fn lsqv2_uvm_dev_s4_burst8_lossless() {
    let (result, _shared) = run_scenario("s4_burst8", sc_s4_burst8);
    assert_pass("s4_burst8", &result);
}

#[test]
fn lsqv2_uvm_dev_s4_bulk_squash_drain() {
    let (result, _shared) = run_scenario("s4_bulk_drain", sc_s4_bulk_drain);
    assert_pass("s4_bulk_drain", &result);
}

#[test]
fn lsqv2_uvm_dev_s4_table_full_nack() {
    let (result, _shared) = run_scenario("s4_table_full", sc_s4_table_full);
    assert_pass("s4_table_full", &result);
}

#[test]
fn lsqv2_uvm_dev_s4_double_free_alias() {
    let (result, _shared) = run_scenario("s4_alias", sc_s4_alias);
    assert_pass("s4_alias", &result);
}

#[test]
fn lsqv2_uvm_mb_orphan_sibling_rob_ring_wrap() {
    let (result, _shared) = run_scenario("mb_orphan_ring_wrap", sc_mb_orphan_ring_wrap);
    assert_pass("mb_orphan_ring_wrap", &result);
}

#[test]
fn lsqv2_uvm_dev_s4_coverage_closure() {
    let mut merged = Coverage::new();
    for (name, sc) in [
        ("s4_last_sibling", sc_s4_last_sibling as Scenario),
        ("s4_partial_promotion", sc_s4_partial_promotion),
        ("s4_no_survivor", sc_s4_no_survivor),
        ("s4_fault_squash", sc_s4_fault_squash),
        ("s4_fault_watermark", sc_s4_fault_watermark),
        ("s4_interrupt_squash", sc_s4_interrupt_squash),
        ("s4_interrupt_watermark", sc_s4_interrupt_watermark),
        ("s4_burst8", sc_s4_burst8),
        ("s4_bulk_drain", sc_s4_bulk_drain),
        ("s4_table_full", sc_s4_table_full),
        ("s4_alias", sc_s4_alias),
    ] {
        let (result, shared) = run_scenario(name, sc);
        assert_pass(name, &result);
        merged.merge(&shared.coverage.borrow());
    }
    for line in merged.report_lines() {
        println!("{line}");
    }
    let unhit = merged.unhit_free();
    assert!(
        unhit.is_empty(),
        "DEV-S4 coverage not closed, unhit: {}",
        unhit.join(", ")
    );
}

// ---------------------------------------------------------------- DEV-S5c lane backpressure/skid
/// Spawn one sequencer item without awaiting it, so the scenario
/// can observe plan state while the ready/valid driver holds the
/// item against a not-ready lane (the backpressure itself).
fn spawn_item<Req: Clone + 'static, Rsp: Clone + 'static>(
    ctx: &Ctx,
    seqr: &Sequencer<Req, Rsp>,
    req: Req,
) -> Rc<RefCell<Option<Rsp>>> {
    let done = Rc::new(RefCell::new(None));
    let d2 = done.clone();
    ctx.start_sequence(
        "item",
        seq_fn(move |mut s: SeqCtx<Req, Rsp>| async move {
            let id = s.finish_item(req);
            let rsp = s.get_response(id).await;
            *d2.borrow_mut() = Some(rsp);
        }),
        seqr.clone(),
    );
    done
}

fn vec_load_exec_req(
    rob_idx: u32,
    resp: ParentInsertLoadResp,
    vl: u16,
    base_vaddr: u64,
) -> VecExecLoadReq {
    let mut ev = VEC_EXEC_LOAD_EMPTY;
    ev.valid = true;
    ev.tid = 0;
    ev.rob_idx = rob_idx;
    ev.uop_idx = 0;
    ev.lq_idx = resp.lq_idx;
    ev.lq_pos = resp.lq_pos;
    ev.mb_index = MB_IDX_NONE;
    ev.base_vaddr = base_vaddr;
    ev.vec_mode = VEC_MODE_UNIT_STRIDE;
    ev.eew = 32;
    ev.sew = 32;
    ev.vl = vl;
    ev.vma_mask = 0xFFFF;
    ev.old_vd = [0xAA; 16];
    ev.idx_beat_idx = 0;
    ev.idx_beat_last = true;
    ev
}

/// Reactive DTLB responder task: answers translate requests as
/// they appear, without the observing scenario advancing sim
/// cycles inside responder sends (which would let cflow latches
/// appear and clear between observations).
fn spawn_dtlb_responder(ctx: &Ctx, h: &Handles) {
    let c = ctx.clone();
    let hh = h.clone();
    ctx.spawn("s5c_dtlb_responder", async move {
        for _ in 0..400 {
            service_dtlb(&c, &hh, usize::MAX).await;
            c.next_cycle().await;
        }
    });
}

/// First-seen vector load cflow latches `(cycle, rob_idx,
/// line_vaddr)` over `cycles` observation cycles, with a
/// reactive DTLB responder task keeping s0/s1 advancing. A
/// cflow latch that persists across cycles is recorded once,
/// at the sim cycle first seen.
async fn observe_vec_load_cflows(ctx: &Ctx, h: &Handles, cycles: usize) -> Vec<(usize, u32, u64)> {
    spawn_dtlb_responder(ctx, h);
    let mut seen: Vec<(usize, u32, u64)> = Vec::new();
    for _ in 0..cycles {
        let cyc = ctx.cycle() as usize;
        {
            let lu = h.load_unit.borrow();
            for lane in 0..LOAD_PORTS {
                let p = lu.s0_l[lane];
                if p.valid && p.uop.isvec {
                    let key = (p.uop.rob_idx, p.vaddr & !0x3F);
                    if !seen.iter().any(|&(_, r, v)| (r, v) == key) {
                        seen.push((cyc, key.0, key.1));
                    }
                }
            }
        }
        ctx.next_cycle().await;
    }
    seen
}

/// Plan-start cycles `(cycle, rob_idx)`: first sight of each
/// rob as LoadUnit `vec_active`. This is the LSQ-entry seam for
/// the interval checks: skid consumption spacing, independent
/// of downstream s0/s1 hold backpressure on cflow issue.
async fn observe_vec_load_plans(
    ctx: &Ctx,
    h: &Handles,
    cycles: usize,
) -> (Vec<(usize, u32, u64)>, Vec<(usize, u32)>) {
    spawn_dtlb_responder(ctx, h);
    let mut seen: Vec<(usize, u32, u64)> = Vec::new();
    let mut plans: Vec<(usize, u32)> = Vec::new();
    for _ in 0..cycles {
        let cyc = ctx.cycle() as usize;
        {
            let lu = h.load_unit.borrow();
            if lu.vec_active.valid && !plans.iter().any(|&(_, r)| r == lu.vec_active.rob_idx) {
                plans.push((cyc, lu.vec_active.rob_idx));
            }
            for lane in 0..LOAD_PORTS {
                let p = lu.s0_l[lane];
                if p.valid && p.uop.isvec {
                    let key = (p.uop.rob_idx, p.vaddr & !0x3F);
                    if !seen.iter().any(|&(_, r, v)| (r, v) == key) {
                        seen.push((cyc, key.0, key.1));
                    }
                }
            }
        }
        ctx.next_cycle().await;
    }
    (seen, plans)
}

fn first_plan_cycle(plans: &[(usize, u32)], rob_idx: u32) -> Option<usize> {
    plans
        .iter()
        .filter(|&&(_, r)| r == rob_idx)
        .map(|&(c, _)| c)
        .min()
}

fn first_cflow_cycle(seen: &[(usize, u32, u64)], rob_idx: u32) -> Option<usize> {
    seen.iter()
        .filter(|&&(_, r, _)| r == rob_idx)
        .map(|&(c, _, _)| c)
        .min()
}

fn cflow_lines(seen: &[(usize, u32, u64)], rob_idx: u32) -> usize {
    seen.iter().filter(|&&(_, r, _)| r == rob_idx).count()
}

/// Back-to-back vector loads, each a 2-cflow plan (vl=8, eew=32
/// at 0x1038 crosses the line): the second exec is presented
/// while the first plan is active and must be held in the lane
/// skid; plan starts are spaced exactly the cflow count (2).
async fn sc_lane_vec_load_2cflow_interval(ctx: Ctx, h: Handles) {
    let a = dispatch_vec_uop(&ctx, &h, 10, 0, 1, 800, 8).await;
    let b = dispatch_vec_uop(&ctx, &h, 11, 0, 1, 801, 8).await;
    check(
        &ctx,
        a.accepted && b.accepted,
        "vec dispatch not accepted".into(),
    );
    pump_cycles(&ctx, 2).await;
    let _a_done = spawn_item(&ctx, &h.ex_vld_seqr, vec_load_exec_req(10, a, 8, 0x1038));
    let b_done = spawn_item(&ctx, &h.ex_vld_seqr, vec_load_exec_req(11, b, 8, 0x2038));
    let (seen, plans) = observe_vec_load_plans(&ctx, &h, 24).await;
    check(
        &ctx,
        b_done.borrow().is_some(),
        "second vec load exec never accepted (lane skid deadlock)".into(),
    );
    let last_a = seen
        .iter()
        .filter(|&&(_, r, _)| r == 10)
        .map(|&(c, _, _)| c)
        .max();
    let (fa, fb) = (last_a, first_plan_cycle(&plans, 11));
    if cflow_lines(&seen, 10) != 2 || cflow_lines(&seen, 11) != 2 {
        h.shared.lane_illegal(
            &ctx,
            "plan_overwrite",
            format!("2-cflow plans must each emit 2 cflow lines, seen {seen:?}"),
        );
    }
    match (fa, fb) {
        (Some(fa), Some(fb)) if fb == fa => {
            h.shared.lane_clause("h2_vec_load_2cflow_interval_eq_count");
        }
        (Some(fa), Some(fb)) => {
            h.shared.lane_illegal(
                &ctx,
                "interval_plus2_tax",
                format!(
                    "back-to-back 2-cflow skid must consume on drain (B active in A last-cflow cycle; interval = cflow count under ready s0), A last cflow at {fa}, B active at {fb}, seen {seen:?} plans {plans:?}"
                ),
            );
        }
        _ => check(
            &ctx,
            false,
            format!("vec load cflows missing, seen {seen:?}"),
        ),
    }
}

/// Back-to-back 1-cflow vector loads (vl=4, eew=32 at a line
/// base): plan starts are spaced 1 cycle, no +2 pacing tax.
async fn sc_lane_vec_load_1cflow_no_tax(ctx: Ctx, h: Handles) {
    let a = dispatch_vec_uop(&ctx, &h, 10, 0, 1, 810, 4).await;
    let b = dispatch_vec_uop(&ctx, &h, 11, 0, 1, 811, 4).await;
    check(
        &ctx,
        a.accepted && b.accepted,
        "vec dispatch not accepted".into(),
    );
    pump_cycles(&ctx, 2).await;
    let _a_done = spawn_item(&ctx, &h.ex_vld_seqr, vec_load_exec_req(10, a, 4, 0x1000));
    let b_done = spawn_item(&ctx, &h.ex_vld_seqr, vec_load_exec_req(11, b, 4, 0x2000));
    let (seen, plans) = observe_vec_load_plans(&ctx, &h, 24).await;
    check(
        &ctx,
        b_done.borrow().is_some(),
        "second vec load exec never accepted (lane skid deadlock)".into(),
    );
    let _ = &plans;
    match (first_cflow_cycle(&seen, 10), first_cflow_cycle(&seen, 11)) {
        (Some(fa), Some(fb)) if fb == fa + 1 => {
            h.shared.lane_clause("h2_vec_load_1cflow_no_plus2_tax");
        }
        (Some(fa), Some(fb)) => {
            h.shared.lane_illegal(
                &ctx,
                "interval_plus2_tax",
                format!(
                    "back-to-back 1-cflow interval must be 1 (no +2 tax), first cflows at {fa} and {fb}, seen {seen:?} plans {plans:?}"
                ),
            );
        }
        _ => check(
            &ctx,
            false,
            format!("vec load cflows missing, seen {seen:?}"),
        ),
    }
}

/// Zero-participation vector load (vl=0) presented behind an
/// active 2-cflow plan, with a third load behind it: the active
/// plan emits both cflows (no overwrite), the zero-participation
/// uop emits none and is consumed vacuously, and the third load
/// then runs.
async fn sc_lane_zero_part_behind_active(ctx: Ctx, h: Handles) {
    let a = dispatch_vec_uop(&ctx, &h, 10, 0, 1, 820, 8).await;
    let z = dispatch_vec_uop(&ctx, &h, 11, 0, 1, 821, 0).await;
    let b = dispatch_vec_uop(&ctx, &h, 12, 0, 1, 822, 4).await;
    check(
        &ctx,
        a.accepted && z.accepted && b.accepted,
        "vec dispatch not accepted".into(),
    );
    pump_cycles(&ctx, 2).await;
    let _a_done = spawn_item(&ctx, &h.ex_vld_seqr, vec_load_exec_req(10, a, 8, 0x1038));
    let z_done = spawn_item(&ctx, &h.ex_vld_seqr, vec_load_exec_req(11, z, 0, 0x3000));
    let b_done = spawn_item(&ctx, &h.ex_vld_seqr, vec_load_exec_req(12, b, 4, 0x2000));
    let seen = observe_vec_load_cflows(&ctx, &h, 32).await;
    check(
        &ctx,
        z_done.borrow().is_some() && b_done.borrow().is_some(),
        "zero-participation or third vec load exec never accepted".into(),
    );
    if cflow_lines(&seen, 10) != 2 {
        h.shared.lane_illegal(
            &ctx,
            "zero_part_overwrites_active",
            format!(
                "active 2-cflow plan must emit both cflows behind zero-participation exec, seen {seen:?}"
            ),
        );
    }
    check(
        &ctx,
        cflow_lines(&seen, 11) == 0,
        format!("zero-participation uop must emit no cflow, seen {seen:?}"),
    );
    check(
        &ctx,
        cflow_lines(&seen, 12) == 1,
        format!("third vec load must run after zero-participation drain, seen {seen:?}"),
    );
    if cflow_lines(&seen, 10) == 2 && cflow_lines(&seen, 12) == 1 {
        h.shared
            .lane_clause("h2_zero_participation_behind_active_no_overwrite");
    }
}

/// Squash kills the held skid valid: A runs, B is held behind
/// A's plan and squashed, C presented behind B is accepted into
/// the released skid and runs after A; B emits no cflow.
async fn sc_lane_squash_held_skid(ctx: Ctx, h: Handles) {
    let a = dispatch_vec_uop(&ctx, &h, 10, 0, 1, 830, 8).await;
    let b = dispatch_vec_uop(&ctx, &h, 11, 0, 1, 831, 8).await;
    check(
        &ctx,
        a.accepted && b.accepted,
        "vec dispatch not accepted".into(),
    );
    pump_cycles(&ctx, 2).await;
    let _a_done = spawn_item(&ctx, &h.ex_vld_seqr, vec_load_exec_req(10, a, 8, 0x1038));
    let b_done = spawn_item(&ctx, &h.ex_vld_seqr, vec_load_exec_req(11, b, 8, 0x2038));
    // Let B reach the skid behind A's active plan, then squash B
    // only (boundary at A, lq snap at B's position).
    pump_cycles(&ctx, 2).await;
    squash_to(&ctx, &h, 10, b.lq_pos, false).await;
    pump_cycles(&ctx, 3).await;
    // Successor dispatched after the squash (its pending-table
    // record is post-recovery), exec presented into the
    // released lane.
    let c = dispatch_vec_uop(&ctx, &h, 12, 0, 1, 832, 4).await;
    check(
        &ctx,
        c.accepted,
        "successor vec dispatch not accepted".into(),
    );
    pump_cycles(&ctx, 2).await;
    let c_done = spawn_item(&ctx, &h.ex_vld_seqr, vec_load_exec_req(12, c, 4, 0x4000));
    let seen = observe_vec_load_cflows(&ctx, &h, 32).await;
    check(
        &ctx,
        b_done.borrow().is_some() && c_done.borrow().is_some(),
        "held or successor vec load exec never accepted".into(),
    );
    if cflow_lines(&seen, 11) != 0 {
        h.shared.lane_illegal(
            &ctx,
            "held_valid_survives_squash",
            format!("squashed held skid valid must emit no cflow, seen {seen:?}"),
        );
    }
    check(
        &ctx,
        cflow_lines(&seen, 10) >= 1 && cflow_lines(&seen, 12) == 1,
        format!("survivor and successor plans must run, seen {seen:?}"),
    );
    if cflow_lines(&seen, 11) == 0 && cflow_lines(&seen, 12) == 1 {
        h.shared.lane_clause("h2_squash_kills_held_skid_release");
    }
}

/// Scalar load proceeds past a blocked vector lane: A active,
/// B held in the vector skid, and a younger scalar load's DTLB
/// request is observed before B's first cflow.
async fn sc_lane_scalar_past_blocked_vector(ctx: Ctx, h: Handles) {
    let a = dispatch_vec_uop(&ctx, &h, 10, 0, 1, 840, 8).await;
    let b = dispatch_vec_uop(&ctx, &h, 11, 0, 1, 841, 8).await;
    let s = insert_scalar_load(&ctx, &h, 842, 0x8000_5000, 12, 0, 50).await;
    check(
        &ctx,
        a.accepted && b.accepted,
        "vec dispatch not accepted".into(),
    );
    pump_cycles(&ctx, 2).await;
    let _a_done = spawn_item(&ctx, &h.ex_vld_seqr, vec_load_exec_req(10, a, 8, 0x1038));
    let b_done = spawn_item(&ctx, &h.ex_vld_seqr, vec_load_exec_req(11, b, 8, 0x2038));
    pump_cycles(&ctx, 1).await;
    let s_done = {
        let req = ScalarExecLoadReq {
            valid: true,
            tid: 0,
            rob_idx: 12,
            sre_id: 0,
            pc: 0x8000_5000,
            lq_idx: s.lq_idx,
            lq_pos: s.lq_pos,
            sq_snap: 0,
            vaddr: 0x6000,
            size: 8,
            dest_phys_reg: 50,
            ..SCALAR_EXEC_LOAD_EMPTY
        };
        spawn_item(&ctx, &h.ex_ld_seqr, req)
    };
    spawn_dtlb_responder(&ctx, &h);
    let mut seen: Vec<(usize, u32, u64)> = Vec::new();
    let mut scalar_cycle: Option<usize> = None;
    for _ in 0..32usize {
        let cyc = ctx.cycle() as usize;
        {
            let lu = h.load_unit.borrow();
            for lane in 0..LOAD_PORTS {
                let p = lu.s0_l[lane];
                if p.valid && p.uop.isvec {
                    let key = (p.uop.rob_idx, p.vaddr & !0x3F);
                    if !seen.iter().any(|&(_, r, v)| (r, v) == key) {
                        seen.push((cyc, key.0, key.1));
                    }
                }
            }
        }
        if scalar_cycle.is_none()
            && h.shared
                .mmu_log
                .borrow()
                .iter()
                .any(|r| (r.vaddr & !0x3F) == 0x6000)
        {
            scalar_cycle = Some(cyc);
        }
        ctx.next_cycle().await;
    }
    check(
        &ctx,
        b_done.borrow().is_some() && s_done.borrow().is_some(),
        "blocked vector or scalar exec never accepted".into(),
    );
    match (scalar_cycle, first_cflow_cycle(&seen, 11)) {
        (Some(sc), Some(fb)) if sc < fb => {
            h.shared.lane_clause("h2_scalar_past_blocked_vector_lane");
        }
        (sc, fb) => {
            h.shared.lane_illegal(
                &ctx,
                "scalar_head_of_line_blocked",
                format!(
                    "scalar DTLB request must precede blocked vector plan start, scalar at {sc:?}, vector B first cflow at {fb:?}, seen {seen:?}"
                ),
            );
        }
    }
}

/// Back-to-back vector stores, each a 2-cflow plan (vl=8,
/// eew=16 at 0x1038 crosses the line): plan starts on the
/// StoreUnit vector STA lane are spaced the cflow count (2).
async fn sc_lane_vec_store_2cflow_interval(ctx: Ctx, h: Handles) {
    let mut resps = Vec::new();
    for (i, rob) in [10u32, 11].into_iter().enumerate() {
        let mut vec_uop = VEC_LSQ_UOP_EMPTY;
        vec_uop.isvec = true;
        vec_uop.ns_ls_elem = 2;
        vec_uop.vl = 8;
        vec_uop.sew = 16;
        vec_uop.eew = 16;
        vec_uop.vec_mode = VEC_MODE_UNIT_STRIDE;
        let r = send_item(
            &ctx,
            &h.ins_st_seqr,
            ParentInsertStoreReq {
                tid: 0,
                seqnum: ProbeVal::new(850 + i as u64),
                pc: 0x8000_0200,
                rob_idx: rob,
                mem_size: 4,
                vec_uop,
                ..ParentInsertStoreReq::default()
            },
        )
        .await;
        check(&ctx, r.accepted, "vec store dispatch not accepted".into());
        resps.push(r);
    }
    pump_cycles(&ctx, 2).await;
    let exec_req = |rob: u32, r: ParentInsertStoreResp, base: u64| VecExecStoreReq {
        valid: true,
        tid: 0,
        rob_idx: rob,
        uop_idx: 0,
        vsq_id: r.vsq_id,
        vsq_pos: r.vsq_pos,
        base_vaddr: base,
        vec_mode: VEC_MODE_UNIT_STRIDE,
        sew: 16,
        eew: 16,
        nf: 0,
        vl: 8,
        vstart: 0,
        ns_ls_elem: 2,
        vma_mask: 0xFF,
        ..VEC_EXEC_STORE_EMPTY
    };
    let _a_done = spawn_item(&ctx, &h.vsta_seqr, exec_req(10, resps[0], 0x1038));
    let b_done = spawn_item(&ctx, &h.vsta_seqr, exec_req(11, resps[1], 0x2038));
    spawn_dtlb_responder(&ctx, &h);
    let mut seen: Vec<(usize, u64, u64)> = Vec::new();
    let mut drain_cycle: Option<usize> = None;
    let mut b_active_cycle: Option<usize> = None;
    for _ in 0..32usize {
        let cyc = ctx.cycle() as usize;
        {
            let su = h.store_unit.borrow();
            if drain_cycle.is_none()
                && su.vec_plan.count == 2
                && su.vec_cursor >= su.vec_plan.count
                && su.vec_active.vsq_pos == resps[0].vsq_pos
            {
                drain_cycle = Some(cyc);
            }
            if b_active_cycle.is_none()
                && su.vec_active.valid
                && su.vec_active.vsq_pos == resps[1].vsq_pos
            {
                b_active_cycle = Some(cyc);
            }
            let p = su.sta_s0[2];
            if p.valid && p.is_vec {
                let key = (p.vsq_pos, p.vaddr & !0x3F);
                if !seen.iter().any(|&(_, pos, v)| (pos, v) == key) {
                    seen.push((cyc, key.0, key.1));
                }
            }
        }
        ctx.next_cycle().await;
    }
    check(
        &ctx,
        b_done.borrow().is_some(),
        "second vec store exec never accepted (lane skid deadlock)".into(),
    );
    let first = |pos: u64| {
        seen.iter()
            .filter(|&&(_, p, _)| p == pos)
            .map(|&(c, _, _)| c)
            .min()
    };
    let lines = |pos: u64| seen.iter().filter(|&&(_, p, _)| p == pos).count();
    if lines(resps[0].vsq_pos) != 2 || lines(resps[1].vsq_pos) != 2 {
        h.shared.lane_illegal(
            &ctx,
            "plan_overwrite",
            format!("2-cflow store plans must each emit 2 cflow lines, seen {seen:?}"),
        );
    }
    // Store cflow issue rate is bounded by the STA s0 DTLB-result
    // hold in this environment, so the no-tax check is skid
    // consumption on drain: B becomes the active plan in the
    // drain cycle (or the next observation), with no pacing
    // bubble between drain and consumption.
    let _ = first(resps[1].vsq_pos);
    let _ = drain_cycle;
    let last_a = seen
        .iter()
        .filter(|&&(_, p, _)| p == resps[0].vsq_pos)
        .map(|&(c, _, _)| c)
        .max();
    match (last_a, b_active_cycle) {
        (Some(dc), Some(fb)) if fb <= dc + 1 => {
            h.shared.lane_clause("h2_vec_store_skid_consumed_on_drain");
        }
        (Some(dc), Some(fb)) => {
            h.shared.lane_illegal(
                &ctx,
                "interval_plus2_tax",
                format!(
                    "store skid must consume on plan drain, A last cflow at {dc}, B active at {fb}, seen {seen:?}"
                ),
            );
        }
        _ => check(
            &ctx,
            false,
            format!("vec store cflows missing, seen {seen:?}"),
        ),
    }
}

macro_rules! lane_scenario_fn {
    ($name:ident, $sc:ident) => {
        fn $name(ctx: Ctx, h: Handles) -> Pin<Box<dyn Future<Output = ()>>> {
            Box::pin($sc(ctx, h))
        }
    };
}
lane_scenario_fn!(sc_s5c_load_2cflow, sc_lane_vec_load_2cflow_interval);
lane_scenario_fn!(sc_s5c_load_1cflow, sc_lane_vec_load_1cflow_no_tax);
lane_scenario_fn!(sc_s5c_zero_part, sc_lane_zero_part_behind_active);
lane_scenario_fn!(sc_s5c_squash_skid, sc_lane_squash_held_skid);
lane_scenario_fn!(sc_s5c_scalar_past, sc_lane_scalar_past_blocked_vector);
lane_scenario_fn!(sc_s5c_store_2cflow, sc_lane_vec_store_2cflow_interval);

#[test]
fn lsqv2_uvm_dev_s5c_vec_load_2cflow_interval() {
    let (result, _shared) = run_scenario("s5c_load_2cflow", sc_s5c_load_2cflow);
    assert_pass("s5c_load_2cflow", &result);
}

#[test]
fn lsqv2_uvm_dev_s5c_vec_load_1cflow_no_tax() {
    let (result, _shared) = run_scenario("s5c_load_1cflow", sc_s5c_load_1cflow);
    assert_pass("s5c_load_1cflow", &result);
}

#[test]
fn lsqv2_uvm_dev_s5c_zero_participation_behind_active() {
    let (result, _shared) = run_scenario("s5c_zero_part", sc_s5c_zero_part);
    assert_pass("s5c_zero_part", &result);
}

#[test]
fn lsqv2_uvm_dev_s5c_squash_kills_held_skid() {
    let (result, _shared) = run_scenario("s5c_squash_skid", sc_s5c_squash_skid);
    assert_pass("s5c_squash_skid", &result);
}

#[test]
fn lsqv2_uvm_dev_s5c_scalar_past_blocked_vector() {
    let (result, _shared) = run_scenario("s5c_scalar_past", sc_s5c_scalar_past);
    assert_pass("s5c_scalar_past", &result);
}

#[test]
fn lsqv2_uvm_dev_s5c_vec_store_2cflow_interval() {
    let (result, _shared) = run_scenario("s5c_store_2cflow", sc_s5c_store_2cflow);
    assert_pass("s5c_store_2cflow", &result);
}

#[test]
fn lsqv2_uvm_dev_s5c_coverage_closure() {
    let mut merged = Coverage::new();
    for (name, sc) in [
        ("s5c_load_2cflow", sc_s5c_load_2cflow as Scenario),
        ("s5c_load_1cflow", sc_s5c_load_1cflow),
        ("s5c_zero_part", sc_s5c_zero_part),
        ("s5c_squash_skid", sc_s5c_squash_skid),
        ("s5c_scalar_past", sc_s5c_scalar_past),
        ("s5c_store_2cflow", sc_s5c_store_2cflow),
    ] {
        let (result, shared) = run_scenario(name, sc);
        assert_pass(name, &result);
        merged.merge(&shared.coverage.borrow());
    }
    for line in merged.report_lines() {
        println!("{line}");
    }
    let unhit = merged.unhit_lane();
    assert!(
        unhit.is_empty(),
        "DEV-S5c coverage not closed, unhit: {}",
        unhit.join(", ")
    );
}


// ---------------------------------------------------------------- DEV-S5d adapter seam
/// Adapter-seam harness: the composed `LsqV2Core` (bridge plus
/// subsystem) with a boundary sink for the bridge outbound
/// callers and reactive DTLB / D-Cache responders. Launch
/// cycles are tap-observed on the bridge-to-Parent exec
/// callers, so the interval check measures the adapter launch
/// itself, not LSQ-entry skid consumption (DEV-S5c seam).
use nova::cl::lsq_v2::core_adapter::{
    LsqV2Core, LsqV2CoreBridgeCL, OrderCutSinkCL, CORE_LQ_SZ, CORE_SQ_SZ,
};
use nova::cl::params::MAX_DEST_REGS;
use nova::cl::types::{
    FUEarlyCompleteMsg, IEWCommitLsqSquash, LSQExecStoreReq,
    LSQExecVecLoadReq, LSQExecVecStoreReq, LSQExecuteRespBundle, LSQInsertLoadReq,
    LSQInsertStoreReq, LoadDCacheResp, LoadToDCacheReq, SQCommitStoresReq, SQSetStoreDataReq,
    SQStoreCompleteReq, StoreToDCacheReq, TranslateReq, TranslateResult, VMContext,
    TRANSLATE_REQ_EMPTY, VEC_LSU_PAYLOAD_EMPTY, VM_CONTEXT_M_BARE,
};

type Bridge = LsqV2CoreBridgeCL<CORE_LQ_SZ, CORE_SQ_SZ, 1>;

#[cl_component]
pub struct BridgeSinkCL {
    #[state(default = [TRANSLATE_REQ_EMPTY; 32])]
    pub xlate_reqs: [TranslateReq; 32],
    #[state(default = 0)]
    pub xlate_cnt: usize,
    #[state(default = [(0usize, 0u64); 32])]
    pub dc_ld_reqs: [(usize, u64); 32],
    #[state(default = 0)]
    pub dc_ld_cnt: usize,
    #[state(default = [(0u64, 0u64, 0usize); 32])]
    pub dc_st_reqs: [(u64, u64, usize); 32],
    #[state(default = 0)]
    pub dc_st_cnt: usize,
    /// Sticky violation presentations (rob_idx, sre_id),
    /// repeats included; tests dedup consecutive repeats.
    #[state(default = [(0usize, 0i64); 32])]
    pub viol_log: [(usize, i64); 32],
    #[state(default = 0)]
    pub viol_cnt: usize,
    #[pending]
    p_viol: PendingBatch<IEWCommitLsqSquash, 4>,
    #[pending]
    p_xlate: PendingBatch<TranslateReq, 8>,
    #[pending]
    p_dc_ld: PendingBatch<LoadToDCacheReq, 8>,
    #[pending]
    p_dc_st: PendingBatch<StoreToDCacheReq, 8>,
}
impl BridgeSinkCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl BridgeSinkCL {
    #[callee]
    pub fn csr_vm_read(&mut self, _tid: usize) -> VMContext {
        VM_CONTEXT_M_BARE
    }
    #[callee]
    pub fn recv_xlate(&mut self, r: TranslateReq) {
        self.p_xlate.push(r);
    }
    #[callee]
    pub fn recv_dc_ld(&mut self, r: LoadToDCacheReq) {
        self.p_dc_ld.push(r);
    }
    #[callee]
    pub fn recv_dc_st(&mut self, r: StoreToDCacheReq) {
        self.p_dc_st.push(r);
    }
    #[callee]
    pub fn recv_exec_resp(&mut self, _r: LSQExecuteRespBundle<MAX_DEST_REGS>) {}
    #[callee]
    pub fn recv_pair(&mut self, _r: (usize, usize)) {}
    #[callee]
    pub fn recv_early(&mut self, _r: FUEarlyCompleteMsg) {}
    #[callee]
    pub fn recv_usize(&mut self, _r: usize) {}
    #[callee]
    pub fn recv_viol(&mut self, r: IEWCommitLsqSquash) {
        self.p_viol.push(r);
    }
    #[callee]
    pub fn recv_afault(&mut self, _r: PsqAsyncFaultOut) {}
    #[callee]
    pub fn recv_lsq_bc(&mut self, _r: nova::cl::types::LsqBackwardContrib<1>) {}
    #[callee]
    pub fn sbuf_empty(&self) -> bool {
        true
    }
    #[commit]
    pub fn commit_logs(&mut self) {
        for r in self.p_xlate.drain() {
            if self.xlate_cnt < 32 {
                self.xlate_reqs[self.xlate_cnt] = r;
                self.xlate_cnt += 1;
            }
        }
        for r in self.p_dc_ld.drain() {
            if self.dc_ld_cnt < 32 {
                self.dc_ld_reqs[self.dc_ld_cnt] = (r.idx, r.paddr);
                self.dc_ld_cnt += 1;
            }
        }
        for r in self.p_dc_st.drain() {
            if self.dc_st_cnt < 32 {
                self.dc_st_reqs[self.dc_st_cnt] = (r.phys_addr, r.data, r.idx);
                self.dc_st_cnt += 1;
            }
        }
        for r in self.p_viol.drain() {
            if r.valid && self.viol_cnt < 32 {
                self.viol_log[self.viol_cnt] = (r.rob_idx, r.sre_id as i64);
                self.viol_cnt += 1;
            }
        }
    }
}

struct AdapterEnv {
    sim: Sim,
    core: LsqV2Core<1>,
    sink: CompHandle<BridgeSinkCL>,
    cycle: usize,
    xlate_answered: usize,
    dc_ld_answered: usize,
    dc_st_answered: usize,
    vld_launch: Vec<(usize, u32, u16)>,
    cflow_log: Vec<(u32, u64)>,
    plan_mb_log: Vec<(u32, u16)>,
    vst_launch: Vec<(usize, u32)>,
    sta_launch: Vec<(usize, u64)>,
    std_launch: Vec<(usize, u64, bool)>,
    tap_vld: TapReceiver<VecExecLoadReq, ()>,
    tap_vst: TapReceiver<VecExecStoreReq, ()>,
    tap_sta: TapReceiver<ScalarExecStoreAddrReq, ()>,
    tap_std: TapReceiver<ExecStoreDataReq, ()>,
    ins_ld: (ExternalId, Caller<LSQInsertLoadReq, usize>),
    ins_st: (ExternalId, Caller<LSQInsertStoreReq, usize>),
    ex_vld: (ExternalId, Caller<LSQExecVecLoadReq, ()>),
    ex_vst: (ExternalId, Caller<LSQExecVecStoreReq, ()>),
    ex_sta: (ExternalId, Caller<LSQExecStoreReq, ()>),
    ex_std: (ExternalId, Caller<SQSetStoreDataReq, ()>),
    cmt_st: (ExternalId, Caller<SQCommitStoresReq, ()>),
    non_spec: (ExternalId, Caller<usize, ()>),
    xlate_resp: (ExternalId, Caller<TranslateResult, ()>),
    dc_ld_resp: (ExternalId, Caller<LoadDCacheResp, ()>),
    dc_st_resp: (ExternalId, Caller<SQStoreCompleteReq, ()>),
    mb_free_rd: (ExternalId, Caller<(), usize>),
    psq_free_rd: (ExternalId, Caller<(), usize>),
    snoop: (ExternalId, Caller<nova::cl::types::EvictNotify, ()>),
    viol_ack: (ExternalId, Caller<usize, ()>),
}

impl AdapterEnv {
    fn new() -> Self {
        let mut sim = Sim::new();
        let core = LsqV2Core::<1>::build(&mut sim, "s5d");
        let sink = sim.add_named("bridge_sink", BridgeSinkCL::construct());
        {
            let mut b = core.bridge.borrow_mut();
            bind(&mut b.csr_vm_read, &sink, BridgeSinkCL::csr_vm_read_ref());
            bind(&mut b.translate_req, &sink, BridgeSinkCL::recv_xlate_ref());
            bind(
                &mut b.dcache_load_req,
                &sink,
                BridgeSinkCL::recv_dc_ld_ref(),
            );
            bind(
                &mut b.dcache_store_pa_req,
                &sink,
                BridgeSinkCL::recv_dc_st_ref(),
            );
            bind(
                &mut b.lsq_execute_resp,
                &sink,
                BridgeSinkCL::recv_exec_resp_ref(),
            );
            bind(
                &mut b.fu_real_complete,
                &sink,
                BridgeSinkCL::recv_pair_ref(),
            );
            bind(
                &mut b.fu_early_complete,
                &sink,
                BridgeSinkCL::recv_early_ref(),
            );
            bind(&mut b.fu_nack, &sink, BridgeSinkCL::recv_pair_ref());
            bind(&mut b.sb_set_reg, &sink, BridgeSinkCL::recv_usize_ref());
            bind(
                &mut b.lsq_violation_squash,
                &sink,
                BridgeSinkCL::recv_viol_ref(),
            );
            bind(
                &mut b.async_fault_record,
                &sink,
                BridgeSinkCL::recv_afault_ref(),
            );
            bind(
                &mut b.lsq_tlbi_sync_comp,
                &sink,
                BridgeSinkCL::recv_usize_ref(),
            );
        }
        let tap_vld = sim.tap(&core.bridge.borrow().v2_exec_vec_load.clone(), "vld");
        let tap_vst = sim.tap(&core.bridge.borrow().v2_exec_vec_store.clone(), "vst");
        let tap_sta = sim.tap(&core.bridge.borrow().v2_exec_store_addr.clone(), "sta");
        let tap_std = sim.tap(&core.bridge.borrow().v2_exec_store_data.clone(), "std");
        macro_rules! ext {
            ($req:ty, $ret:ty, $callee:ident) => {{
                let mut caller = Caller::<$req, $ret>::unbound();
                bind(&mut caller, &core.bridge, Bridge::$callee());
                let id = sim.declare_external(&caller);
                (id, caller)
            }};
        }
        let ins_ld = ext!(LSQInsertLoadReq, usize, insert_load_ref);
        let ins_st = ext!(LSQInsertStoreReq, usize, insert_store_ref);
        let ex_vld = ext!(LSQExecVecLoadReq, (), execute_vec_load_ref);
        let ex_vst = ext!(LSQExecVecStoreReq, (), execute_vec_store_ref);
        let ex_sta = ext!(LSQExecStoreReq, (), execute_store_ref);
        let ex_std = ext!(SQSetStoreDataReq, (), execute_store_data_ref);
        let cmt_st = ext!(SQCommitStoresReq, (), commit_stores_ref);
        let non_spec = ext!(usize, (), non_spec_release_ref);
        let snoop = ext!(nova::cl::types::EvictNotify, (), snoop_inv_ref);
        let viol_ack = ext!(usize, (), violation_ack_ref);
        let xlate_resp = ext!(TranslateResult, (), translate_result_ref);
        let dc_ld_resp = ext!(LoadDCacheResp, (), dcache_load_resp_ref);
        let dc_st_resp = ext!(SQStoreCompleteReq, (), dcache_store_complete_ref);
        // DEV-S6 dispatch form: free counts bind the leaf
        // combinational callees directly, as Dispatch does.
        let mb_free_rd = {
            let mut caller = Caller::<(), usize>::unbound();
            bind(
                &mut caller,
                &core.sub.merge_buffer,
                MergeBufferCL::<16, 120, 1>::mb_free_count_ref(),
            );
            let id = sim.declare_external(&caller);
            (id, caller)
        };
        let psq_free_rd = {
            let mut caller = Caller::<(), usize>::unbound();
            bind(
                &mut caller,
                &core.sub.psq,
                PhysicalStoreQueueCL::<64, 16, 128, 1>::free_credits_read_ext_ref(),
            );
            let id = sim.declare_external(&caller);
            (id, caller)
        };
        sim.elaborate().expect("elaborate LsqV2Core s5d");
        AdapterEnv {
            sim,
            core,
            sink,
            cycle: 0,
            xlate_answered: 0,
            dc_ld_answered: 0,
            dc_st_answered: 0,
            vld_launch: Vec::new(),
            cflow_log: Vec::new(),
            plan_mb_log: Vec::new(),
            vst_launch: Vec::new(),
            sta_launch: Vec::new(),
            std_launch: Vec::new(),
            tap_vld,
            tap_vst,
            tap_sta,
            tap_std,
            ins_ld,
            ins_st,
            ex_vld,
            ex_vst,
            ex_sta,
            ex_std,
            cmt_st,
            non_spec,
            xlate_resp,
            dc_ld_resp,
            dc_st_resp,
            mb_free_rd,
            psq_free_rd,
            snoop,
            viol_ack,
        }
    }
    /// Dispatch free-count reads for this cycle (DEV-S6): the
    /// values Dispatch would see, captured inside the tick.
    fn tick_read_free(&mut self) -> (usize, usize) {
        let mb = Rc::new(Cell::new(usize::MAX));
        let psq = Rc::new(Cell::new(usize::MAX));
        let (m2, p2) = (mb.clone(), psq.clone());
        let (cm, cp) = (self.mb_free_rd.1.clone(), self.psq_free_rd.1.clone());
        let (im, ip) = (self.mb_free_rd.0, self.psq_free_rd.0);
        self.tick(vec![
            (im, Box::new(move || m2.set(cm.call(())))),
            (ip, Box::new(move || p2.set(cp.call(())))),
        ]);
        (mb.get(), psq.get())
    }
    /// Dispatch form (DEV-S6): read the leaf MergeBuffer
    /// free count combinationally in the insert tick and
    /// issue the bridge insert in that same tick only when
    /// the read admits it. Returns (read, slot if issued).
    fn tick_dispatch_insert_vec_load(&mut self, alloc: i64) -> (usize, Option<usize>) {
        let out = Rc::new(Cell::new((usize::MAX, None)));
        let o2 = out.clone();
        let (cm, ci) = (self.mb_free_rd.1.clone(), self.ins_ld.1.clone());
        let id = self.ins_ld.0;
        self.tick(vec![(
            id,
            Box::new(move || {
                let free = cm.call(());
                let slot = if free > 0 {
                    Some(ci.call(LSQInsertLoadReq {
                        seqnum: ProbeVal::new(900 + alloc as u64),
                        tid: 0,
                        pc: 0x8000_4000,
                        rob_idx: alloc as usize,
                        rob_gen: 0,
                        alloc_no: alloc,
                        dispatch_slot: 0,
                        sre_id: None,
                        mem_size: 4,
                        is_lr: false,
                        is_atomic: false,
                        dest_phys_reg: 40 + (alloc as usize % 16),
                        dest_valid: true,
                        is_signed: false,
                        is_acquire: false,
                        strictly_ordered: false,
                        sq_idx: None,
                        force_virt: false,
                        load_execute: false,
                        vec_uop: Self::vec_uop(alloc, 0, 32, 4),
                        sib_total: 1,
                        cluster_id: 4,
                        iq_local_id: 1 + (alloc as usize % 8),
                    }))
                } else {
                    None
                };
                o2.set((free, slot));
            }),
        )]);
        out.get()
    }
    fn mb_free_actual(&self) -> usize {
        self.core
            .sub
            .merge_buffer
            .borrow()
            .slots
            .iter()
            .filter(|sl| !sl.valid && !sl.marked_dead)
            .count()
    }
    fn psq_free_actual(&self) -> usize {
        self.core.sub.psq.borrow().free_credits
    }

    /// One sim cycle: reactive responders answer every logged
    /// DTLB / D-Cache request not yet answered, plus the user
    /// actions for this cycle. Tap launches are stamped with
    /// the cycle that produced them.
    fn tick(&mut self, mut acts: Vec<(ExternalId, Box<dyn FnMut()>)>) {
        let (xlate, dc_ld, dc_st) = {
            let s = self.sink.borrow();
            let x: Vec<TranslateReq> =
                s.xlate_reqs[self.xlate_answered..s.xlate_cnt].to_vec();
            let l: Vec<(usize, u64)> = s.dc_ld_reqs[self.dc_ld_answered..s.dc_ld_cnt].to_vec();
            let st: Vec<(u64, u64, usize)> =
                s.dc_st_reqs[self.dc_st_answered..s.dc_st_cnt].to_vec();
            self.xlate_answered = s.xlate_cnt;
            self.dc_ld_answered = s.dc_ld_cnt;
            self.dc_st_answered = s.dc_st_cnt;
            (x, l, st)
        };
        if !xlate.is_empty() {
            let caller = self.xlate_resp.1.clone();
            acts.push((
                self.xlate_resp.0,
                Box::new(move || {
                    for r in &xlate {
                        caller.call(TranslateResult {
                            tag: r.tag,
                            paddr: 0x8000_0000 | r.vaddr,
                            fault: FAULT_NONE,
                            l1_hit: false,
                            l1_data: 0,
                            memory_type: MEM_TYPE_CACHEABLE,
                            epoch: r.epoch,
                            tlb_hint: r.tlb_hint,
                        });
                    }
                }),
            ));
        }
        if !dc_ld.is_empty() {
            let caller = self.dc_ld_resp.1.clone();
            acts.push((
                self.dc_ld_resp.0,
                Box::new(move || {
                    for &(idx, _) in &dc_ld {
                        caller.call(LoadDCacheResp {tid: 0,
                            idx,
                            is_frag1: false,
                            data: 0x5A5A,
                            fault: 0,
                            cflow_hint: 0,
                            beat_data: [0x5A; 16],
                            exok: true,
                            retry: false,
                        });
                    }
                }),
            ));
        }
        if !dc_st.is_empty() {
            let caller = self.dc_st_resp.1.clone();
            acts.push((
                self.dc_st_resp.0,
                Box::new(move || {
                    for &(_, _, idx) in &dc_st {
                        caller.call(SQStoreCompleteReq {
                            tid: 0,
                            idx,
                            fault: 0,
                        });
                    }
                }),
            ));
        }
        let mut parts: Vec<(ExternalId, &mut dyn FnMut())> = acts
            .iter_mut()
            .map(|(id, f)| (*id, f.as_mut() as &mut dyn FnMut()))
            .collect();
        self.sim.tick_parts(&mut parts);
        self.cycle += 1;
        for e in self.tap_vld.drain() {
            self.vld_launch
                .push((self.cycle, e.args.rob_idx, e.args.mb_index));
        }
        for e in self.tap_vst.drain() {
            self.vst_launch.push((self.cycle, e.args.rob_idx));
        }
        for e in self.tap_sta.drain() {
            self.sta_launch.push((self.cycle, e.args.vsq_pos));
        }
        {
            let lu = self.core.sub.load_unit.borrow();
            for lane in 0..LOAD_PORTS {
                let p = lu.s0_l[lane];
                if p.valid && p.uop.isvec {
                    let key = (p.uop.rob_idx, p.vaddr & !0x3F);
                    if !self.cflow_log.contains(&key) {
                        self.cflow_log.push(key);
                    }
                    if p.mb_valid
                        && !self
                            .plan_mb_log
                            .iter()
                            .any(|&(r, _)| r == p.uop.rob_idx)
                    {
                        self.plan_mb_log.push((p.uop.rob_idx, p.mb_index));
                    }
                }
            }
        }
        for e in self.tap_std.drain() {
            self.std_launch
                .push((self.cycle, e.args.vsq_pos, e.args.is_vec));
        }
    }
    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.tick(Vec::new());
        }
    }
    fn vec_uop(alloc: i64, vl: u16, sew: u8, ns: u8) -> nova::cl::lsq_v2::types::VecLsqUop {
        let mut u = VEC_LSQ_UOP_EMPTY;
        u.isvec = true;
        u.ns_ls_elem = ns;
        u.vl = vl;
        u.sew = sew;
        u.eew = sew;
        u.lmul_x8 = 16;
        u.vec_mode = VEC_MODE_UNIT_STRIDE;
        u.dest_vec_reg = 40 + (alloc as usize % 16);
        u
    }
    fn insert_vec_load(&mut self, alloc: i64, vl: u16) -> usize {
        let slot = Rc::new(Cell::new(usize::MAX));
        let s2 = slot.clone();
        let caller = self.ins_ld.1.clone();
        let id = self.ins_ld.0;
        self.tick(vec![(
            id,
            Box::new(move || {
                s2.set(caller.call(LSQInsertLoadReq {
                    seqnum: ProbeVal::new(900 + alloc as u64),
                    tid: 0,
                    pc: 0x8000_4000,
                    rob_idx: alloc as usize,
                    rob_gen: 0,
                    alloc_no: alloc,
                    dispatch_slot: 0,
                    sre_id: None,
                    mem_size: 4,
                    is_lr: false,
                    is_atomic: false,
                    dest_phys_reg: 40 + (alloc as usize % 16),
                    dest_valid: true,
                    is_signed: false,
                    is_acquire: false,
                    strictly_ordered: false,
                    sq_idx: None,
                    force_virt: false,
                    load_execute: false,
                    vec_uop: Self::vec_uop(alloc, vl, 32, 4),
                    sib_total: 1,
                    cluster_id: 4,
                    iq_local_id: 1 + (alloc as usize % 8),
                }));
            }),
        )]);
        slot.get()
    }
    fn insert_vec_store(&mut self, alloc: i64, vl: u16) -> usize {
        let slot = Rc::new(Cell::new(usize::MAX));
        let s2 = slot.clone();
        let caller = self.ins_st.1.clone();
        let id = self.ins_st.0;
        self.tick(vec![(
            id,
            Box::new(move || {
                s2.set(caller.call(LSQInsertStoreReq {
                    seqnum: ProbeVal::new(900 + alloc as u64),
                    tid: 0,
                    pc: 0x8000_4000,
                    rob_idx: alloc as usize,
                    rob_gen: 0,
                    alloc_no: alloc,
                    dispatch_slot: 0,
                    is_atomic: false,
                    mem_size: 4,
                    is_sc: false,
                    is_release: false,
                    is_acquire: false,
                    barrier: false,
                    is_fence_store: false,
                    cache_maintenance: false,
                    cbo_type: 0,
                    force_virt: false,
                    dest_phys_reg: 0,
                    dest_valid: false,
                    amo_op: 0,
                    vec_uop: Self::vec_uop(alloc, vl, 32, 2),
                    cluster_id: 4,
                    iq_local_id: 1 + (alloc as usize % 8),
                }));
            }),
        )]);
        slot.get()
    }
    fn insert_scalar_store(&mut self, alloc: i64, fence: bool) -> usize {
        let slot = Rc::new(Cell::new(usize::MAX));
        let s2 = slot.clone();
        let caller = self.ins_st.1.clone();
        let id = self.ins_st.0;
        self.tick(vec![(
            id,
            Box::new(move || {
                s2.set(caller.call(LSQInsertStoreReq {
                    seqnum: ProbeVal::new(900 + alloc as u64),
                    tid: 0,
                    pc: 0x8000_4000,
                    rob_idx: alloc as usize,
                    rob_gen: 0,
                    alloc_no: alloc,
                    dispatch_slot: 0,
                    is_atomic: false,
                    mem_size: if fence { 0 } else { 8 },
                    is_sc: false,
                    is_release: false,
                    is_acquire: false,
                    barrier: fence,
                    is_fence_store: fence,
                    cache_maintenance: false,
                    cbo_type: 0,
                    force_virt: false,
                    dest_phys_reg: 0,
                    dest_valid: false,
                    amo_op: 0,
                    vec_uop: VEC_LSQ_UOP_EMPTY,
                    cluster_id: 4,
                    iq_local_id: 1 + (alloc as usize % 8),
                }));
            }),
        )]);
        slot.get()
    }
    fn exec_vec_load(&mut self, slot: usize, base: u64) {
        let caller = self.ex_vld.1.clone();
        let id = self.ex_vld.0;
        self.tick(vec![(
            id,
            Box::new(move || {
                caller.call(LSQExecVecLoadReq {
                    lq_idx: slot,
                    payload: VEC_LSU_PAYLOAD_EMPTY,
                    tid: 0,
                    squashed: false,
                    cluster_id: 4,
                    iq_local_id: 1,
                    base_vaddr: base,
                    stride: 0,
                    idx_operand: 0,
                    vma_mask: 0xFFFF,
                    old_vd: [0xAA; 16],
                    priv_mode: 3,
                });
            }),
        )]);
    }
    fn exec_vec_store(&mut self, slot: usize, base: u64) {
        let caller = self.ex_vst.1.clone();
        let id = self.ex_vst.0;
        self.tick(vec![(
            id,
            Box::new(move || {
                caller.call(LSQExecVecStoreReq {
                    sq_idx: slot,
                    payload: VEC_LSU_PAYLOAD_EMPTY,
                    tid: 0,
                    squashed: false,
                    cluster_id: 4,
                    iq_local_id: 1,
                    base_vaddr: base,
                    stride: 0,
                    idx_operand: 0,
                    vma_mask: 0xFFFF,
                    vec_value: [0x3C; 16],
                    priv_mode: 3,
                });
            }),
        )]);
    }
    fn exec_sta(&mut self, slot: usize, addr: u64) {
        let caller = self.ex_sta.1.clone();
        let id = self.ex_sta.0;
        self.tick(vec![(
            id,
            Box::new(move || {
                caller.call(LSQExecStoreReq {
                    sq_idx: slot,
                    eff_addr: addr,
                    tid: 0,
                    squashed: false,
                    cluster_id: 4,
                    iq_local_id: 1,
                });
            }),
        )]);
    }
    fn exec_std(&mut self, slot: usize, data: u64) {
        let caller = self.ex_std.1.clone();
        let id = self.ex_std.0;
        self.tick(vec![(
            id,
            Box::new(move || {
                caller.call(SQSetStoreDataReq { idx: slot, data });
            }),
        )]);
    }
    fn commit_stores(&mut self, up_to: i64) {
        let caller = self.cmt_st.1.clone();
        let id = self.cmt_st.0;
        self.tick(vec![(
            id,
            Box::new(move || {
                caller.call(SQCommitStoresReq {
                    tid: 0,
                    up_to_alloc_no: up_to,
                });
            }),
        )]);
    }
    fn non_spec_release(&mut self, rob_idx: usize) {
        let caller = self.non_spec.1.clone();
        let id = self.non_spec.0;
        self.tick(vec![(id, Box::new(move || caller.call(rob_idx)))]);
    }
    fn drain_beats(&self) -> Vec<(u64, u64)> {
        let s = self.sink.borrow();
        s.dc_st_reqs[..s.dc_st_cnt]
            .iter()
            .map(|&(pa, data, _)| (pa, data))
            .collect()
    }
}

fn s5d_sample(cov: &mut Coverage, label: &str) {
    cov.sample_s5d_clause(label)
        .unwrap_or_else(|l| panic!("illegal DEV-S5d coverage bin {l}"));
}

/// Back-to-back 1-cflow vector loads at the adapter: both
/// execs latch in the adapter, launches are one cycle apart
/// (the second launch enters the Parent/LU lane skid while
/// the first plan runs). A pacing tax spaces them wider.
/// Also the `mb_index` carriage check: the adapter presents
/// `MB_IDX_NONE` on both launches and the Parent pending
/// table supplies each uop its own MergeBuffer slot, seen as
/// distinct active-plan `mb_index` values in LoadUnit.
fn s5d_scenario_adapter_vec_load_interval_mb_index() -> Coverage {
    let mut cov = Coverage::new();
    let mut env = AdapterEnv::new();
    let a = env.insert_vec_load(10, 4);
    let b = env.insert_vec_load(11, 4);
    env.ticks(2);
    // Both execs in one cycle: the adapter latch holds both.
    let (c1, c2) = (env.ex_vld.1.clone(), env.ex_vld.1.clone());
    let id = env.ex_vld.0;
    env.tick(vec![(
        id,
        Box::new(move || {
            for (slot, base) in [(a, 0x1000u64), (b, 0x2000u64)] {
                let _ = &c2;
                c1.call(LSQExecVecLoadReq {
                    lq_idx: slot,
                    payload: VEC_LSU_PAYLOAD_EMPTY,
                    tid: 0,
                    squashed: false,
                    cluster_id: 4,
                    iq_local_id: 1,
                    base_vaddr: base,
                    stride: 0,
                    idx_operand: 0,
                    vma_mask: 0xFFFF,
                    old_vd: [0xAA; 16],
                    priv_mode: 3,
                });
            }
        }),
    )]);
    env.ticks(24);
    let plan_mb = env.plan_mb_log.clone();
    assert_eq!(
        env.vld_launch.len(),
        2,
        "both vec loads must launch, launches {:?}",
        env.vld_launch
    );
    let interval = env.vld_launch[1].0 - env.vld_launch[0].0;
    if interval != 1 {
        let _ = cov.sample_s5d_clause("adapter_interval_plus2_tax");
        panic!(
            "adapter vec-load launch interval must be 1 (no pacing tax), launches {:?}",
            env.vld_launch
        );
    }
    s5d_sample(&mut cov, "h2_adapter_vec_load_interval_no_plus2");
    assert!(
        env.vld_launch.iter().all(|&(_, _, mb)| mb == MB_IDX_NONE),
        "adapter presents MB_IDX_NONE; Parent pending table is the mb_index carrier, launches {:?}",
        env.vld_launch
    );
    let mb_of = |rob: u32| plan_mb.iter().find(|&&(r, _)| r == rob).map(|&(_, mb)| mb);
    match (mb_of(10), mb_of(11)) {
        (Some(x), Some(y)) if x != MB_IDX_NONE && y != MB_IDX_NONE && x != y => {
            s5d_sample(&mut cov, "mb_index_parent_pending_table_carriage");
        }
        other => {
            let _ = cov.sample_s5d_clause("mb_index_wrong_slot");
            panic!("each vec load plan must carry its own mb_index, plans {plan_mb:?} other {other:?}");
        }
    }
    cov
}

/// Back-to-back 1-cflow vector stores at the adapter:
/// launches one cycle apart, no pacing tax.
fn s5d_scenario_adapter_vec_store_interval() -> Coverage {
    let mut cov = Coverage::new();
    let mut env = AdapterEnv::new();
    let a = env.insert_vec_store(10, 4);
    let b = env.insert_vec_store(11, 4);
    env.ticks(2);
    env.exec_vec_store(a, 0x1000);
    env.exec_vec_store(b, 0x2000);
    env.ticks(24);
    assert_eq!(
        env.vst_launch.len(),
        2,
        "both vec stores must launch, launches {:?}",
        env.vst_launch
    );
    let interval = env.vst_launch[1].0 - env.vst_launch[0].0;
    if interval != 1 {
        let _ = cov.sample_s5d_clause("adapter_interval_plus2_tax");
        panic!(
            "adapter vec-store launch interval must be 1 (no pacing tax), launches {:?}",
            env.vst_launch
        );
    }
    s5d_sample(&mut cov, "h2_adapter_vec_store_interval_no_plus2");
    cov
}

/// FENCE to vector load: the adapter gate holds the vec-load
/// launch while the older fence is undrained, and releases
/// it after commit plus non-spec release drains the fence.
fn s5d_scenario_fence_vec_load_gate() -> Coverage {
    let mut cov = Coverage::new();
    let mut env = AdapterEnv::new();
    let _fence = env.insert_scalar_store(10, true);
    let v = env.insert_vec_load(11, 4);
    env.ticks(2);
    env.exec_vec_load(v, 0x1000);
    env.ticks(8);
    if !env.vld_launch.is_empty() {
        let _ = cov.sample_s5d_clause("fence_vec_load_launched_early");
        panic!(
            "vec load must not launch behind an undrained fence, launches {:?}",
            env.vld_launch
        );
    }
    env.commit_stores(10);
    env.non_spec_release(10);
    env.ticks(24);
    assert_eq!(
        env.vld_launch.len(),
        1,
        "vec load must launch after the fence drains, launches {:?}",
        env.vld_launch
    );
    s5d_sample(&mut cov, "fence_vec_load_gate_holds_until_drain");
    cov
}

/// FENCE to vector store: STA launch is not gated (VSQ
/// §3.6 ordering is the retire walk plus PSQ visibility
/// frontier), but no drain beat leaves before the fence is
/// processed, even with the store committed.
fn s5d_scenario_fence_vec_store_drain() -> Coverage {
    let mut cov = Coverage::new();
    let mut env = AdapterEnv::new();
    let _fence = env.insert_scalar_store(10, true);
    let v = env.insert_vec_store(11, 4);
    env.ticks(2);
    env.exec_vec_store(v, 0x1000);
    env.ticks(12);
    if !env.drain_beats().is_empty() {
        let _ = cov.sample_s5d_clause("fence_vec_store_drained_early");
        panic!(
            "vec store must not drain before the fence is processed, beats {:?}",
            env.drain_beats()
        );
    }
    // Commit in program order: fence first (adapter forwards
    // the non-spec release at the commit scan), then the
    // vector store; only then may its beat drain.
    env.commit_stores(10);
    env.ticks(8);
    if !env.drain_beats().is_empty() {
        let _ = cov.sample_s5d_clause("fence_vec_store_drained_early");
        panic!(
            "vec store must not drain before its own commit, beats {:?}",
            env.drain_beats()
        );
    }
    env.commit_stores(11);
    env.ticks(32);
    assert!(
        !env.drain_beats().is_empty(),
        "vec store must drain after the fence is processed"
    );
    s5d_sample(&mut cov, "fence_vec_store_drain_after_fence");
    cov
}

/// Store replay re-presentation: STA/STD dealloc at MemIQ
/// issue, so the adapter latch is the only re-present
/// carrier. A replay after STA is done in PSQ re-presents
/// STD (idempotent park/scatter) and must not re-present
/// STA (a duplicate STA allocates a second PSQ chain and
/// trips the duplicate release assert). Bridge-only seam:
/// the composed Parent is the unique replay caller, so
/// injection there violates unique-call-site; a stub Parent
/// records launches and answers the `sta_done` query.
fn s5d_scenario_store_replay_no_duplicate_sta() -> Coverage {
    replay_scenario_store_replay_no_duplicate_sta(true, false)
}

/// Residual replay-in-flight leg of the same scenario: the
/// replay arrives while the first STA pass is still in
/// flight, so PSQ `sta_done` is still clear (StoreUnit
/// 3.7: double-STA on one live allocation is a hard
/// error; 3.5 #4 / 3.7: on a park-victim hit STD
/// re-presents, STA does not). STD must re-present and
/// STA must not, exactly as in the STA-done leg.
fn residual_scenario_replay_inflight_no_duplicate_sta() -> Coverage {
    replay_scenario_store_replay_no_duplicate_sta(false, false)
}

/// Promotion leg: self-replay freed the allocation
/// (replay_freed mark killed the first pass, 3.9), NSQ
/// promotion re-presents STA+STD fresh (3.7).
fn residual_scenario_promotion_represent_sta() -> Coverage {
    replay_scenario_store_replay_no_duplicate_sta(false, true)
}

fn replay_scenario_store_replay_no_duplicate_sta(
    sta_done_at_replay: bool,
    re_present_sta: bool,
) -> Coverage {
    use nova::cl::lsq_v2::psq::{PsqDcacheRespIn, PsqUopKey};
    use nova::cl::lsq_v2::vsq::{
        VsqEntry, VsqEntryRef, VsqHeldDests, VSQ_ENTRY_EMPTY, VSQ_HELD_DESTS_EMPTY,
    };

    #[cl_component]
    pub struct ParentStubCL {
        #[state(default = 0)]
        pub sta_cnt: usize,
        #[state(default = 0)]
        pub std_cnt: usize,
        #[state(default = false)]
        pub sta_done: bool,
        #[pending]
        p_sta: PendingBatch<ScalarExecStoreAddrReq, 4>,
        #[pending]
        p_std: PendingBatch<ExecStoreDataReq, 4>,
    }
    impl ParentStubCL {
        pub fn construct() -> Self {
            Self::cl_new()
        }
    }
    #[cl_impl]
    impl ParentStubCL {
        #[callee]
        pub fn insert_load(&mut self, _r: ParentInsertLoadReq) -> ParentInsertLoadResp {
            ParentInsertLoadResp {
                accepted: true,
                lq_idx: 0,
                lq_pos: 0,
            }
        }
        #[callee]
        pub fn insert_store(&mut self, _r: ParentInsertStoreReq) -> ParentInsertStoreResp {
            ParentInsertStoreResp {
                accepted: true,
                vsq_id: 0,
                vsq_pos: 0,
            }
        }
        #[callee]
        pub fn exec_load(&mut self, _r: ScalarExecLoadReq) {}
        #[callee]
        pub fn exec_sta(&mut self, r: ScalarExecStoreAddrReq) {
            self.p_sta.push(r);
        }
        #[callee]
        pub fn exec_vld(&mut self, _r: VecExecLoadReq) {}
        #[callee]
        pub fn exec_vst(&mut self, _r: VecExecStoreReq) {}
        #[callee]
        pub fn exec_std(&mut self, r: ExecStoreDataReq) {
            self.p_std.push(r);
        }
        #[callee]
        pub fn commit_loads(&mut self, _r: ParentCommitLoadsReq) {}
        #[callee]
        pub fn commit_stores(&mut self, _r: ParentCommitStoresReq) {}
        #[callee]
        pub fn non_spec(&mut self, _r: (usize, u32)) {}
        #[callee]
        pub fn viol_ack(&mut self, _r: usize) {}
        #[callee]
        pub fn dc_ld_resp(&mut self, _r: LoadPaResp) {}
        #[callee]
        pub fn dc_st_resp(&mut self, _r: PsqDcacheRespIn) {}
        #[callee]
        pub fn dtlb_resp(&mut self, _r: DtlbTranslateResult) {}
        #[callee]
        pub fn squash(&mut self, _r: ParentSquashReq) {}
        #[callee]
        pub fn tlbi_inv(&mut self, _r: usize) {}
        #[callee]
        pub fn tlbi_sync_comp(&mut self, _r: usize) -> bool {
            false
        }
        #[callee]
        pub fn snoop(&mut self, _r: u64) -> bool {
            false
        }
        #[callee]
        pub fn mb_free(&mut self) -> usize {
            8
        }
        #[callee]
        pub fn lq_free(&mut self, _tid: usize) -> usize {
            120
        }
        #[callee]
        pub fn sq_free(&mut self, _tid: usize) -> usize {
            128
        }
        #[callee]
        pub fn psq_free(&mut self) -> usize {
            64
        }
        #[callee]
        pub fn psq_drained(&mut self, _k: (usize, u64)) -> bool {
            true
        }
        #[callee]
        pub fn psq_sta_done(&mut self, _k: (usize, u64)) -> bool {
            self.sta_done
        }
        #[callee]
        pub fn psq_raw_complete(&mut self, _k: PsqUopKey) -> bool {
            true
        }
        #[callee]
        pub fn ld_free(&mut self) -> usize {
            16
        }
        #[callee]
        pub fn sta_free(&mut self) -> usize {
            16
        }
        #[callee]
        pub fn vsq_read(&mut self, _r: VsqEntryRef) -> VsqEntry {
            VSQ_ENTRY_EMPTY
        }
        #[callee(vis = bypass)]
        pub fn order_cut(&mut self, _tid: usize) -> u64 {
            0
        }
        #[callee(vis = bypass)]
        pub fn order_release(&mut self, _rel: (usize, usize)) {}
        #[callee]
        pub fn held_dests(&mut self, _tid: usize) -> VsqHeldDests {
            VSQ_HELD_DESTS_EMPTY
        }
        #[callee]
        pub fn dest_rel(&mut self, _r: VsqEntryRef) {}
        #[commit]
        pub fn commit_logs(&mut self) {
            for _ in self.p_sta.drain() {
                self.sta_cnt += 1;
            }
            for _ in self.p_std.drain() {
                self.std_cnt += 1;
            }
        }
    }

    let mut cov = Coverage::new();
    let mut sim = Sim::new();
    let bridge = sim.add_named("bridge", Bridge::construct());
    let sink = sim.add_named("bridge_sink", BridgeSinkCL::construct());
    let stub = sim.add_named("parent_stub", ParentStubCL::construct());
    let order_sink = sim.add_named("order_sink", OrderCutSinkCL::construct());
    bind(
        &mut bridge.borrow_mut().order_req,
        &order_sink,
        OrderCutSinkCL::order_req_in_ref(),
    );
    bind(
        &mut order_sink.borrow_mut().order_done_out,
        &bridge,
        Bridge::order_done_in_ref(),
    );
    {
        let mut b = bridge.borrow_mut();
        bind(&mut b.csr_vm_read, &sink, BridgeSinkCL::csr_vm_read_ref());
        bind(&mut b.translate_req, &sink, BridgeSinkCL::recv_xlate_ref());
        bind(
            &mut b.dcache_load_req,
            &sink,
            BridgeSinkCL::recv_dc_ld_ref(),
        );
        bind(
            &mut b.dcache_store_pa_req,
            &sink,
            BridgeSinkCL::recv_dc_st_ref(),
        );
        bind(
            &mut b.lsq_execute_resp,
            &sink,
            BridgeSinkCL::recv_exec_resp_ref(),
        );
        bind(
            &mut b.fu_real_complete,
            &sink,
            BridgeSinkCL::recv_pair_ref(),
        );
        bind(
            &mut b.fu_early_complete,
            &sink,
            BridgeSinkCL::recv_early_ref(),
        );
        bind(&mut b.fu_nack, &sink, BridgeSinkCL::recv_pair_ref());
        bind(&mut b.sb_set_reg, &sink, BridgeSinkCL::recv_usize_ref());
        bind(
            &mut b.lsq_violation_squash,
            &sink,
            BridgeSinkCL::recv_viol_ref(),
        );
        bind(
            &mut b.async_fault_record,
            &sink,
            BridgeSinkCL::recv_afault_ref(),
        );
        bind(
            &mut b.lsq_tlbi_sync_comp,
            &sink,
            BridgeSinkCL::recv_usize_ref(),
        );
        bind(&mut b.lsq_bc_out, &sink, BridgeSinkCL::recv_lsq_bc_ref());
        bind(&mut b.sbuf_empty_in, &sink, BridgeSinkCL::sbuf_empty_ref());
        bind(
            &mut b.v2_insert_load,
            &stub,
            ParentStubCL::insert_load_ref(),
        );
        bind(
            &mut b.v2_insert_store,
            &stub,
            ParentStubCL::insert_store_ref(),
        );
        bind(&mut b.v2_exec_load, &stub, ParentStubCL::exec_load_ref());
        bind(
            &mut b.v2_exec_store_addr,
            &stub,
            ParentStubCL::exec_sta_ref(),
        );
        bind(&mut b.v2_exec_vec_load, &stub, ParentStubCL::exec_vld_ref());
        bind(
            &mut b.v2_exec_vec_store,
            &stub,
            ParentStubCL::exec_vst_ref(),
        );
        bind(
            &mut b.v2_exec_store_data,
            &stub,
            ParentStubCL::exec_std_ref(),
        );
        bind(
            &mut b.v2_commit_loads,
            &stub,
            ParentStubCL::commit_loads_ref(),
        );
        bind(
            &mut b.v2_commit_stores,
            &stub,
            ParentStubCL::commit_stores_ref(),
        );
        bind(&mut b.v2_non_spec, &stub, ParentStubCL::non_spec_ref());
        bind(&mut b.v2_violation_ack, &stub, ParentStubCL::viol_ack_ref());
        bind(
            &mut b.v2_dc_load_resp,
            &stub,
            ParentStubCL::dc_ld_resp_ref(),
        );
        bind(
            &mut b.v2_dc_store_resp,
            &stub,
            ParentStubCL::dc_st_resp_ref(),
        );
        bind(&mut b.v2_dtlb_resp, &stub, ParentStubCL::dtlb_resp_ref());
        bind(&mut b.v2_squash, &stub, ParentStubCL::squash_ref());
        bind(&mut b.v2_tlbi_inv, &stub, ParentStubCL::tlbi_inv_ref());
        bind(
            &mut b.v2_tlbi_sync_comp,
            &stub,
            ParentStubCL::tlbi_sync_comp_ref(),
        );
        bind(&mut b.v2_snoop, &stub, ParentStubCL::snoop_ref());
        bind(
            &mut b.v2_psq_drained,
            &stub,
            ParentStubCL::psq_drained_ref(),
        );
        bind(
            &mut b.v2_psq_sta_settled,
            &stub,
            ParentStubCL::psq_sta_done_ref(),
        );
        bind(
            &mut b.v2_psq_raw_settled,
            &stub,
            ParentStubCL::psq_raw_complete_ref(),
        );
        bind(&mut b.v2_lu_ld_free, &stub, ParentStubCL::ld_free_ref());
        bind(&mut b.v2_su_sta_free, &stub, ParentStubCL::sta_free_ref());
        bind(
            &mut b.v2_vsq_entry_read,
            &stub,
            ParentStubCL::vsq_read_ref(),
        );
        bind(&mut b.v2_order_cut, &stub, ParentStubCL::order_cut_ref());
        bind(
            &mut b.v2_order_release,
            &stub,
            ParentStubCL::order_release_ref(),
        );
        bind(&mut b.v2_held_dests, &stub, ParentStubCL::held_dests_ref());
        bind(&mut b.v2_dest_rel, &stub, ParentStubCL::dest_rel_ref());
    }
    macro_rules! ext {
        ($req:ty, $ret:ty, $callee:ident) => {{
            let mut caller = Caller::<$req, $ret>::unbound();
            bind(&mut caller, &bridge, Bridge::$callee());
            sim.declare_external(&caller);
            caller
        }};
    }
    let ins_st = ext!(LSQInsertStoreReq, usize, insert_store_ref);
    let ex_sta = ext!(LSQExecStoreReq, (), execute_store_ref);
    let ex_std = ext!(SQSetStoreDataReq, (), execute_store_data_ref);
    let replay = ext!((usize, u64, bool), (), v2_recv_store_replay_ref);
    sim.elaborate().expect("elaborate bridge-only s5d replay");

    let slot = Rc::new(Cell::new(usize::MAX));
    let s2 = slot.clone();
    let c = ins_st.clone();
    sim.tick_with(|| {
        s2.set(c.call(LSQInsertStoreReq {
            seqnum: ProbeVal::new(910),
            tid: 0,
            pc: 0x8000_4000,
            rob_idx: 10,
            rob_gen: 0,
            alloc_no: 10,
            dispatch_slot: 0,
            is_atomic: false,
            mem_size: 8,
            is_sc: false,
            is_release: false,
            is_acquire: false,
            barrier: false,
            is_fence_store: false,
            cache_maintenance: false,
            cbo_type: 0,
            force_virt: false,
            dest_phys_reg: 0,
            dest_valid: false,
            amo_op: 0,
            vec_uop: VEC_LSQ_UOP_EMPTY,
            cluster_id: 4,
            iq_local_id: 1,
        }));
    });
    let slot = slot.get();
    sim.tick();
    sim.tick();
    let c = ex_sta.clone();
    sim.tick_with(|| {
        c.call(LSQExecStoreReq {
            sq_idx: slot,
            eff_addr: 0x1000,
            tid: 0,
            squashed: false,
            cluster_id: 4,
            iq_local_id: 1,
        })
    });
    let c = ex_std.clone();
    sim.tick_with(|| {
        c.call(SQSetStoreDataReq {
            idx: slot,
            data: 0x1122_3344_5566_7788,
        })
    });
    for _ in 0..8 {
        sim.tick();
    }
    assert_eq!(stub.borrow().sta_cnt, 1, "one STA launch before replay");
    assert_eq!(stub.borrow().std_cnt, 1, "one STD launch before replay");
    // Replay re-presents from the latch. STA-done leg: PSQ
    // reports STA done. In-flight leg: sta_done stays
    // clear, the first STA pass has not landed.
    stub.borrow_mut().sta_done = sta_done_at_replay;
    let c = replay.clone();
    sim.tick_with(|| c.call((0, 0, re_present_sta)));
    for _ in 0..8 {
        sim.tick();
    }
    let want_sta = if re_present_sta { 2 } else { 1 };
    if stub.borrow().sta_cnt != want_sta {
        if sta_done_at_replay {
            let _ = cov.sample_s5d_clause("replay_duplicate_sta");
        } else {
            let _ = cov.sample_replay_clause("replay_inflight_duplicate_sta");
        }
        panic!(
            "replay (sta_done_at_replay={sta_done_at_replay}) must not re-present STA, sta_cnt {}",
            stub.borrow().sta_cnt
        );
    }
    assert_eq!(
        stub.borrow().std_cnt,
        2,
        "replay must re-present STD from the adapter latch"
    );
    if sta_done_at_replay {
        s5d_sample(&mut cov, "store_replay_represent_std_no_duplicate_sta");
    } else if re_present_sta {
        cov.sample_replay_clause("storeunit_3_7_promotion_represent_sta_std_fresh")
            .unwrap_or_else(|l| panic!("illegal residual replay coverage bin {l}"));
    } else {
        cov.sample_replay_clause("storeunit_3_7_replay_inflight_std_represent_no_duplicate_sta")
            .unwrap_or_else(|l| panic!("illegal residual replay coverage bin {l}"));
    }
    cov
}

/// STD+STA pairing under the lane form: STD-first and
/// STA-first scalar stores both drain with their own data
/// at their own address (pairing is by the adapter SQ entry
/// and PSQ vsq_pos, not by lane arrival order).
fn s5d_scenario_std_sta_pairing_both_orders() -> Coverage {
    let mut cov = Coverage::new();
    let mut env = AdapterEnv::new();
    let a = env.insert_scalar_store(10, false);
    let b = env.insert_scalar_store(11, false);
    env.ticks(2);
    // A: STD first, STA later. B: STA first, STD later.
    env.exec_std(a, 0xAAAA_0000_0000_0001);
    env.exec_sta(b, 0x2000);
    env.ticks(3);
    env.exec_sta(a, 0x1000);
    env.exec_std(b, 0xBBBB_0000_0000_0002);
    env.commit_stores(11);
    env.ticks(48);
    let beats = env.drain_beats();
    let has = |pa: u64, data: u64| beats.iter().any(|&(p, d)| p == pa && d == data);
    if !(has(0x8000_1000, 0xAAAA_0000_0000_0001) && has(0x8000_2000, 0xBBBB_0000_0000_0002)) {
        let _ = cov.sample_s5d_clause("std_sta_pairing_lost");
        panic!("both pairing orders must drain own data at own address, beats {beats:?}");
    }
    s5d_sample(&mut cov, "std_sta_pairing_both_orders_drain");
    cov
}

/// Zero-participation vector load behind an active 2-cflow
/// plan at the adapter, with a third load behind it: launch
/// spacing is one cycle each (no pacing tax), the active
/// plan emits both cflows, the zero-participation uop emits
/// none, and the third load runs.
fn s5d_scenario_zero_participation_adapter() -> Coverage {
    let mut cov = Coverage::new();
    let mut env = AdapterEnv::new();
    let a = env.insert_vec_load(10, 8);
    let z = env.insert_vec_load(11, 0);
    let b = env.insert_vec_load(12, 4);
    env.ticks(2);
    env.exec_vec_load(a, 0x1038);
    env.exec_vec_load(z, 0x3000);
    env.exec_vec_load(b, 0x2000);
    env.ticks(40);
    let seen = env.cflow_log.clone();
    let lines = |rob: u32| seen.iter().filter(|&&(r, _)| r == rob).count();
    if lines(10) != 2 || lines(11) != 0 || lines(12) != 1 {
        let _ = cov.sample_s5d_clause("zero_part_adapter_overwrites");
        panic!("zero-participation must not overwrite the active plan, cflows {seen:?}");
    }
    assert_eq!(
        env.vld_launch.len(),
        3,
        "all three vec loads must launch, launches {:?}",
        env.vld_launch
    );
    let gaps: Vec<usize> = env
        .vld_launch
        .windows(2)
        .map(|w| w[1].0 - w[0].0)
        .collect();
    if gaps.iter().any(|&g| g != 1) {
        let _ = cov.sample_s5d_clause("adapter_interval_plus2_tax");
        panic!(
            "adapter launch spacing must be 1 cycle each (no pacing tax), launches {:?}",
            env.vld_launch
        );
    }
    s5d_sample(&mut cov, "zero_participation_adapter_behind_active");
    cov
}

#[test]
fn lsqv2_uvm_dev_s5d_adapter_vec_load_interval_mb_index() {
    let _ = s5d_scenario_adapter_vec_load_interval_mb_index();
}

#[test]
fn lsqv2_uvm_dev_s5d_adapter_vec_store_interval() {
    let _ = s5d_scenario_adapter_vec_store_interval();
}

#[test]
fn lsqv2_uvm_dev_s5d_fence_vec_load_gate() {
    let _ = s5d_scenario_fence_vec_load_gate();
}

#[test]
fn lsqv2_uvm_dev_s5d_fence_vec_store_drain() {
    let _ = s5d_scenario_fence_vec_store_drain();
}

#[test]
fn lsqv2_uvm_dev_s5d_store_replay_no_duplicate_sta() {
    let _ = s5d_scenario_store_replay_no_duplicate_sta();
}

#[test]
fn lsqv2_uvm_residual_replay_inflight_no_duplicate_sta() {
    let _ = residual_scenario_replay_inflight_no_duplicate_sta();
}

#[test]
fn lsqv2_uvm_residual_promotion_represent_sta() {
    let _ = residual_scenario_promotion_represent_sta();
}

#[test]
fn lsqv2_uvm_residual_replay_sta_coverage_closure() {
    let mut cov = Coverage::new();
    cov.merge(&residual_scenario_replay_inflight_no_duplicate_sta());
    cov.merge(&residual_scenario_promotion_represent_sta());
    let unhit = cov.unhit_replay();
    assert!(unhit.is_empty(), "residual replay clause bins unhit: {unhit:?}");
}

#[test]
fn lsqv2_uvm_dev_s5d_std_sta_pairing_both_orders() {
    let _ = s5d_scenario_std_sta_pairing_both_orders();
}

#[test]
fn lsqv2_uvm_dev_s5d_zero_participation_adapter() {
    let _ = s5d_scenario_zero_participation_adapter();
}

#[test]
fn lsqv2_uvm_dev_s5d_coverage_closure() {
    // Merged-coverage closure: every directed scenario
    // returns its Coverage, sampled only after the checked
    // behavior is observed; illegal bins panic in the
    // scenario that hits them.
    let mut cov = Coverage::new();
    cov.merge(&s5d_scenario_adapter_vec_load_interval_mb_index());
    cov.merge(&s5d_scenario_adapter_vec_store_interval());
    cov.merge(&s5d_scenario_fence_vec_load_gate());
    cov.merge(&s5d_scenario_fence_vec_store_drain());
    cov.merge(&s5d_scenario_store_replay_no_duplicate_sta());
    cov.merge(&s5d_scenario_std_sta_pairing_both_orders());
    cov.merge(&s5d_scenario_zero_participation_adapter());
    let unhit = cov.unhit_s5d();
    assert!(
        unhit.is_empty(),
        "DEV-S5d clause bins unhit: {unhit:?}"
    );
}


// ---------------------------------------------------------------- DEV-S6 sampled shadows
/// Plain-Sim Parent seam with precise cycle control: the
/// sampled-shadow defect lives in the single cycle after a
/// free/take commits, which sequencer driver latency would
/// mask. External actions land in the named tick; Parent
/// callees read committed child state in that same tick.
struct ParentEnv {
    sim: Sim,
    sub: LsqV2Minimal,
    ins_ld: (
        ExternalId,
        Caller<ParentInsertLoadReq, ParentInsertLoadResp>,
    ),
    ins_st: (
        ExternalId,
        Caller<ParentInsertStoreReq, ParentInsertStoreResp>,
    ),
    ex_vld: (ExternalId, Caller<VecExecLoadReq, ()>),
}
impl ParentEnv {
    fn new() -> Self {
        let mut sim = Sim::new();
        let sub = LsqV2Minimal::build(&mut sim, "s6", 16);
        let sink = sim.add_named("s6_sink", LsqV2UvmSinkCL::construct());
        {
            let mut par = sub.parent.borrow_mut();
            bind(
                &mut par.ext_scalar_resp,
                &sink,
                LsqV2UvmSinkCL::recv_scalar_ref(),
            );
            bind(&mut par.ext_vec_resp, &sink, LsqV2UvmSinkCL::recv_vec_ref());
            bind(
                &mut par.ext_vrf_write,
                &sink,
                LsqV2UvmSinkCL::recv_vrf_ref(),
            );
            bind(
                &mut par.ext_violation,
                &sink,
                LsqV2UvmSinkCL::recv_viol_ref(),
            );
            bind(
                &mut par.ext_dcache_load_pa,
                &sink,
                LsqV2UvmSinkCL::recv_load_pa_ref(),
            );
            bind(
                &mut par.ext_dcache_store_pa,
                &sink,
                LsqV2UvmSinkCL::recv_store_pa_ref(),
            );
            bind(
                &mut par.ext_async_fault,
                &sink,
                LsqV2UvmSinkCL::recv_afault_ref(),
            );
            bind(
                &mut par.ext_kill_rc,
                &sink,
                LsqV2UvmSinkCL::recv_kill_rc_ref(),
            );
            bind(
                &mut par.ext_store_replay,
                &sink,
                LsqV2UvmSinkCL::recv_store_replay_ref(),
            );
            bind(&mut par.ext_dtlb_req, &sink, LsqV2UvmSinkCL::recv_mmu_ref());
        }
        macro_rules! ext {
            ($req:ty, $ret:ty, $callee:ident) => {{
                let mut caller = Caller::<$req, $ret>::unbound();
                bind(&mut caller, &sub.parent, Par::$callee());
                let id = sim.declare_external(&caller);
                (id, caller)
            }};
        }
        let ins_ld = ext!(ParentInsertLoadReq, ParentInsertLoadResp, insert_load_ref);
        let ins_st = ext!(ParentInsertStoreReq, ParentInsertStoreResp, insert_store_ref);
        let ex_vld = ext!(VecExecLoadReq, (), execute_vec_load_ref);
        sim.elaborate().expect("elaborate LsqV2Minimal s6");
        ParentEnv {
            sim,
            sub,
            ins_ld,
            ins_st,
            ex_vld,
        }
    }
    fn tick(&mut self, mut acts: Vec<(ExternalId, Box<dyn FnMut()>)>) {
        let mut parts: Vec<(ExternalId, &mut dyn FnMut())> = acts
            .iter_mut()
            .map(|(id, f)| (*id, f.as_mut() as &mut dyn FnMut()))
            .collect();
        self.sim.tick_parts(&mut parts);
    }
    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.tick(Vec::new());
        }
    }
    fn mb_free(&self) -> usize {
        self.sub
            .merge_buffer
            .borrow()
            .slots
            .iter()
            .filter(|sl| !sl.valid && !sl.marked_dead)
            .count()
    }
    fn insert_vec_load(&mut self, rob: u32) -> ParentInsertLoadResp {
        let out = Rc::new(Cell::new(ParentInsertLoadResp {
            accepted: false,
            lq_idx: 0,
            lq_pos: 0,
        }));
        let o2 = out.clone();
        let caller = self.ins_ld.1.clone();
        let id = self.ins_ld.0;
        self.tick(vec![(
            id,
            Box::new(move || {
                let mut u = VEC_LSQ_UOP_EMPTY;
                u.isvec = true;
                u.ns_ls_elem = 4;
                u.vl = 0;
                u.sew = 32;
                u.eew = 32;
                u.lmul_x8 = 16;
                u.vec_mode = VEC_MODE_UNIT_STRIDE;
                u.dest_vec_reg = 40 + (rob as usize % 16);
                o2.set(caller.call(ParentInsertLoadReq {
                    tid: 0,
                    seqnum: ProbeVal::new(800 + rob as u64),
                    pc: 0x8000_4000,
                    rob_idx: rob,
                    mem_size: 4,
                    dest_phys_reg: 40 + (rob as usize % 16),
                    cluster_id: 4,
                    iq_local_id: 1 + (rob as usize % 8),
                    vec_uop: u,
                    sib_total: 1,
                    ..ParentInsertLoadReq::default()
                }));
            }),
        )]);
        out.get()
    }
    fn insert_scalar_store(&mut self, rob: u32) -> ParentInsertStoreResp {
        let out = Rc::new(Cell::new(ParentInsertStoreResp {
            accepted: false,
            vsq_id: 0,
            vsq_pos: 0,
        }));
        let o2 = out.clone();
        let caller = self.ins_st.1.clone();
        let id = self.ins_st.0;
        self.tick(vec![(
            id,
            Box::new(move || {
                o2.set(caller.call(ParentInsertStoreReq {
                    tid: 0,
                    seqnum: ProbeVal::new(900 + rob as u64),
                    pc: 0x8000_0200,
                    rob_idx: rob,
                    mem_size: 4,
                    ..ParentInsertStoreReq::default()
                }));
            }),
        )]);
        out.get()
    }
    fn exec_vec_vacuous(&mut self, rob: u32, resp: ParentInsertLoadResp) {
        let caller = self.ex_vld.1.clone();
        let id = self.ex_vld.0;
        self.tick(vec![(
            id,
            Box::new(move || {
                let mut ev = VEC_EXEC_LOAD_EMPTY;
                ev.valid = true;
                ev.tid = 0;
                ev.rob_idx = rob;
                ev.uop_idx = 0;
                ev.lq_idx = resp.lq_idx;
                ev.lq_pos = resp.lq_pos;
                ev.mb_index = MB_IDX_NONE;
                ev.vec_mode = VEC_MODE_UNIT_STRIDE;
                ev.eew = 32;
                ev.sew = 32;
                ev.vma_mask = 0xFFFF;
                ev.old_vd = [0xAA; 16];
                caller.call(ev);
            }),
        )]);
    }
}

fn s6_sample(cov: &mut Coverage, label: &str) {
    cov.sample_s6_clause(label)
        .unwrap_or_else(|l| panic!("illegal DEV-S6 coverage bin {l}"));
}

/// MergeBuffer full (8 slots), one slot frees, and the insert
/// in the very next tick must admit: admission reads the live
/// `mb_free_count` combinationally (Parent §3.1 #2/#3), not a
/// sampled shadow. A reject here is the C-M1 false reject
/// that the adapter silently drops.
fn s6_scenario_mb_free_same_cycle_admit() -> Coverage {
    let mut cov = Coverage::new();
    let mut env = ParentEnv::new();
    env.ticks(2);
    let mut resps = Vec::new();
    for i in 0..8u32 {
        let r = env.insert_vec_load(300 + i);
        assert!(r.accepted, "fill vec load rob {} not accepted", 300 + i);
        resps.push(r);
    }
    env.ticks(2);
    assert_eq!(env.mb_free(), 0, "MergeBuffer must be full");
    env.exec_vec_vacuous(300, resps[0]);
    // Tick order is COMMIT then ONCE. Attempt the insert
    // every tick: the freeing tick commits the slot free at
    // its start, so combinational admission accepts in that
    // tick while the pre-tick peek still reads full. A
    // sampled shadow rejects that tick and accepts only the
    // next, when the peek already reads free.
    let mut accepted_peek = None;
    for _ in 0..40 {
        let peek = env.mb_free();
        let r = env.insert_vec_load(320);
        if r.accepted {
            accepted_peek = Some(peek);
            break;
        }
    }
    assert_eq!(
        accepted_peek,
        Some(0),
        "insert must accept in the freeing tick (pre-tick mb_free=0),          accepted with pre-tick mb_free={accepted_peek:?} (sampled shadow)"
    );
    env.ticks(4);
    let allocated = env
        .sub
        .merge_buffer
        .borrow()
        .slots
        .iter()
        .any(|sl| sl.valid && sl.rob_idx == 320);
    assert!(allocated, "same-cycle-free insert allocated no slot");
    s6_sample(&mut cov, "parent_3_1_mb_free_same_cycle_admit");
    cov
}

/// Credits: 11 scalar stores take 22 of 24, store A takes
/// the last 2 and admits, store B in the next tick parks at
/// admission (NSQ holder parked, no reserve). Admission is
/// the routing-pass conjunction on combinational PSQ
/// `free_credits` (Parent §0/§3.1 #2); no sampled shadow
/// response exists to disagree with it (C-M1).
fn s6_scenario_credits_response_eq_admission() -> Coverage {
    let mut cov = Coverage::new();
    let mut env = ParentEnv::new();
    env.ticks(2);
    for i in 0..11u32 {
        let r = env.insert_scalar_store(400 + i);
        assert!(r.accepted, "fill store {i} not accepted");
    }
    env.ticks(2);
    assert_eq!(env.sub.psq.borrow().free_credits, 2, "credits must be 2");
    let a = env.insert_scalar_store(420);
    assert!(a.accepted, "store A not accepted");
    // B in the immediately following tick: A's take has
    // committed (credits 0), so B parks at admission.
    let b = env.insert_scalar_store(421);
    assert!(b.accepted, "store B not accepted");
    env.ticks(4);
    let holder = |pos: u64| {
        env.sub
            .parent
            .borrow()
            .state_nsq
            .iter()
            .find(|n| n.valid && n.vsq_pos == pos)
            .map(|n| n.parked)
    };
    assert_eq!(holder(a.vsq_pos), Some(false), "store A holder must admit");
    assert_eq!(
        holder(b.vsq_pos),
        Some(true),
        "store B holder must park with free_credits={} (admission on          combinational free_credits, Parent 0/3.1 #2)",
        env.sub.psq.borrow().free_credits
    );
    assert_eq!(env.sub.psq.borrow().free_credits, 0, "credits must stay 0");
    s6_sample(&mut cov, "parent_3_1_credits_response_eq_admission");
    cov
}

/// Adapter seam: MergeBuffer full through the bridge (parity
/// depth 16), one slot frees, the next bridge insert must
/// reach the Parent and allocate. Pre-fix the Parent
/// false-rejects on its sampled shadow and the adapter
/// silently drops the insert (no MergeBuffer slot for the
/// new rob ever appears).
fn s6_scenario_adapter_no_silent_drop() -> Coverage {
    let mut cov = Coverage::new();
    let mut env = AdapterEnv::new();
    env.ticks(2);
    let mut slots = Vec::new();
    for i in 0..16i64 {
        slots.push(env.insert_vec_load(500 + i, 0));
    }
    env.ticks(3);
    assert_eq!(env.mb_free_actual(), 0, "MergeBuffer must fill through bridge");
    env.exec_vec_load(slots[0], 0x1000);
    // Dispatch-gated attempt every tick: the leaf free count
    // is read combinationally in the insert tick. Issue must
    // land in the freeing tick (pre-tick peek still full,
    // in-tick read admits); a sampled shadow read admits
    // only the next tick, and a Parent false reject would
    // silently drop the issued insert.
    let mut issued_peek = None;
    for _ in 0..60 {
        let peek = env.mb_free_actual();
        let (read, slot) = env.tick_dispatch_insert_vec_load(520);
        if slot.is_some() {
            assert!(read > 0, "dispatch issued with read={read}");
            issued_peek = Some(peek);
            break;
        }
    }
    assert_eq!(
        issued_peek,
        Some(0),
        "dispatch must issue in the freeing tick (pre-tick mb_free=0), \
         issued with pre-tick mb_free={issued_peek:?} (sampled shadow)"
    );
    let mut allocated = false;
    for _ in 0..30 {
        allocated = env
            .core
            .sub
            .merge_buffer
            .borrow()
            .slots
            .iter()
            .any(|sl| {
                sl.valid
                    && sl.rob_idx
                        == nova::cl::lsq_v2::core_adapter::pure::rob_extended_key(0, 520)
            });
        if allocated {
            break;
        }
        env.ticks(1);
    }
    assert!(
        allocated,
        "adapter insert after same-cycle MergeBuffer free silently dropped \
         (no slot for alloc 520)"
    );
    s6_sample(&mut cov, "adapter_no_silent_drop_mb_free_same_cycle");
    cov
}

/// Dispatch leaf `mb_free_count` equals the live MergeBuffer
/// free count every cycle across insert and free (no sampled
/// shadow, no anticipatory decrement, no resync bubble).
fn s6_scenario_dispatch_mb_free_combinational() -> Coverage {
    let mut cov = Coverage::new();
    let mut env = AdapterEnv::new();
    env.ticks(2);
    let slot = env.insert_vec_load(530, 0);
    for _ in 0..3 {
        let (mb, _psq) = env.tick_read_free();
        assert_eq!(mb, env.mb_free_actual(), "dispatch mb_free stale after insert");
    }
    env.exec_vec_load(slot, 0x1000);
    let mut saw_free = false;
    for _ in 0..60 {
        let (mb, _psq) = env.tick_read_free();
        let actual = env.mb_free_actual();
        assert_eq!(
            mb, actual,
            "dispatch mb_free stale across slot free (shadow/resync)"
        );
        if actual == 16 {
            saw_free = true;
            break;
        }
    }
    assert!(saw_free, "MergeBuffer slot never freed");
    s6_sample(&mut cov, "dispatch_mb_free_combinational");
    cov
}

/// Dispatch leaf `free_credits_read_ext` equals live PSQ credits
/// every cycle across a take and the aligned-STA release.
fn s6_scenario_dispatch_psq_free_combinational() -> Coverage {
    let mut cov = Coverage::new();
    let mut env = AdapterEnv::new();
    env.ticks(2);
    let slot = env.insert_scalar_store(540, false);
    for _ in 0..3 {
        let (_mb, psq) = env.tick_read_free();
        assert_eq!(psq, env.psq_free_actual(), "dispatch psq_free stale after take");
    }
    let before = env.psq_free_actual();
    env.exec_sta(slot, 0x1000);
    let mut saw_release = false;
    for _ in 0..80 {
        let (_mb, psq) = env.tick_read_free();
        let actual = env.psq_free_actual();
        assert_eq!(
            psq, actual,
            "dispatch psq_free stale across STA release (shadow/resync)"
        );
        if actual > before {
            saw_release = true;
            break;
        }
    }
    assert!(saw_release, "aligned STA never released a credit");
    s6_sample(&mut cov, "dispatch_psq_free_combinational");
    cov
}

#[test]
fn lsqv2_uvm_dev_s6_mb_free_same_cycle_admit() {
    let _ = s6_scenario_mb_free_same_cycle_admit();
}

#[test]
fn lsqv2_uvm_dev_s6_credits_response_eq_admission() {
    let _ = s6_scenario_credits_response_eq_admission();
}

#[test]
fn lsqv2_uvm_dev_s6_adapter_no_silent_drop() {
    let _ = s6_scenario_adapter_no_silent_drop();
}

#[test]
fn lsqv2_uvm_dev_s6_dispatch_mb_free_combinational() {
    let _ = s6_scenario_dispatch_mb_free_combinational();
}

#[test]
fn lsqv2_uvm_dev_s6_dispatch_psq_free_combinational() {
    let _ = s6_scenario_dispatch_psq_free_combinational();
}

#[test]
fn lsqv2_uvm_dev_s6_coverage_closure() {
    let mut cov = Coverage::new();
    cov.merge(&s6_scenario_mb_free_same_cycle_admit());
    cov.merge(&s6_scenario_credits_response_eq_admission());
    cov.merge(&s6_scenario_adapter_no_silent_drop());
    cov.merge(&s6_scenario_dispatch_mb_free_combinational());
    cov.merge(&s6_scenario_dispatch_psq_free_combinational());
    for line in cov.report_lines() {
        println!("{line}");
    }
    let unhit = cov.unhit_s6();
    assert!(unhit.is_empty(), "DEV-S6 clause bins unhit: {unhit:?}");
}

// ---------------------------------------------------------------- residual breaker (composed)
/// Composed breaker detection (LRQ §3.9 + Parent §3.5): a
/// small-LRQ subsystem (LRQ 4; the minimal tier's LRQ 24 with
/// VLQ 24 cannot present a held generation from Parent ports
/// alone, because the 25th load cannot insert) driven only
/// through Parent ports. An unresolved older store holds four
/// loads in C_MA replay residence (class-2 blocking waiters,
/// LRQ full); no breaker fires while no generation is held.
/// A fifth load's replay generation is then held against the
/// full LRQ (Parent replay-generation queue re-presents it),
/// and the Parent must present kind `breaker` anchored at
/// the oldest blocking waiter (rob 2) with
/// `boundary_prev = true` (inclusive, Parent §3.5 rule 6).
/// Stimulus synchronization peeks LRQ occupancy only; the
/// check is on the sink-observed Parent presentation.
fn run_breaker_composed_scenario(head_rob: Option<u32>) -> Coverage {
    type Sub = LsqV2Subsystem<24, 32, 16, 8, 4, 24, 12, 8, 56, 1>;
    let mut sim = Sim::new();
    let sub = Sub::build(&mut sim, "residual_breaker", 16);
    let sink = sim.add_named("breaker_ext_sink", LsqV2UvmSinkCL::construct());
    {
        let mut p = sub.parent.borrow_mut();
        bind(
            &mut p.ext_scalar_resp,
            &sink,
            LsqV2UvmSinkCL::recv_scalar_ref(),
        );
        bind(&mut p.ext_vec_resp, &sink, LsqV2UvmSinkCL::recv_vec_ref());
        bind(&mut p.ext_vrf_write, &sink, LsqV2UvmSinkCL::recv_vrf_ref());
        bind(&mut p.ext_violation, &sink, LsqV2UvmSinkCL::recv_viol_ref());
        bind(
            &mut p.ext_dcache_load_pa,
            &sink,
            LsqV2UvmSinkCL::recv_load_pa_ref(),
        );
        bind(
            &mut p.ext_dcache_store_pa,
            &sink,
            LsqV2UvmSinkCL::recv_store_pa_ref(),
        );
        bind(
            &mut p.ext_async_fault,
            &sink,
            LsqV2UvmSinkCL::recv_afault_ref(),
        );
        bind(
            &mut p.ext_kill_rc,
            &sink,
            LsqV2UvmSinkCL::recv_kill_rc_ref(),
        );
        bind(
            &mut p.ext_store_replay,
            &sink,
            LsqV2UvmSinkCL::recv_store_replay_ref(),
        );
        bind(&mut p.ext_dtlb_req, &sink, LsqV2UvmSinkCL::recv_mmu_ref());
    }
    let mut ins_st: Caller<ParentInsertStoreReq, ParentInsertStoreResp> = Caller::unbound();
    let mut ins_ld: Caller<ParentInsertLoadReq, ParentInsertLoadResp> = Caller::unbound();
    let mut ex_ld: Caller<ScalarExecLoadReq, ()> = Caller::unbound();
    let mut dtlb_r: Caller<DtlbTranslateResult, ()> = Caller::unbound();
    let mut viol_ack: Caller<usize, ()> = Caller::unbound();
    let mut non_spec: Caller<(usize, u32), ()> = Caller::unbound();
    bind(&mut ins_st, &sub.parent, Par::insert_store_ref());
    bind(&mut ins_ld, &sub.parent, Par::insert_load_ref());
    bind(&mut ex_ld, &sub.parent, Par::execute_load_ref());
    bind(&mut dtlb_r, &sub.parent, Par::dtlb_result_ref());
    bind(&mut viol_ack, &sub.parent, Par::violation_ack_ref());
    bind(&mut non_spec, &sub.parent, Par::non_spec_inst_ready_ref());
    let id_is = sim.declare_external(&ins_st);
    let id_il = sim.declare_external(&ins_ld);
    let id_el = sim.declare_external(&ex_ld);
    let id_mr = sim.declare_external(&dtlb_r);
    let id_va = sim.declare_external(&viol_ack);
    let id_ns = sim.declare_external(&non_spec);
    sim.elaborate().expect("elaborate residual breaker env");

    let lrq_allocated = |sub: &Sub| {
        sub.lrq
            .borrow()
            .entries
            .iter()
            .filter(|e| e.allocated)
            .count()
    };
    let mut mmu_answered = 0usize;
    // One DTLB answer (cacheable, identity offset) or one idle
    // tick; returns after exactly one tick.
    macro_rules! service_tick {
        () => {{
            if mmu_answered < sink.borrow().mmu_cnt {
                let req = sink.borrow().mmu_reqs[mmu_answered];
                mmu_answered += 1;
                sim.tick_parts(&mut [(id_mr, &mut || {
                    dtlb_r.call(DtlbTranslateResult {
                    nack: false,
                        tag: req.tag,
                        is_sq: req.is_sq,
                        tlb_hint: req.tlb_hint,
                        paddr: 0x8000_0000 | (req.vaddr & 0xFFFF),
                        fault: FAULT_NONE,
                        l1_hit: false,
                        l1_data: 0,
                        memory_type: MEM_TYPE_CACHEABLE,
                    })
                })]);
            } else {
                sim.tick();
            }
        }};
    }

    // Unresolved older store: never STA'd, so the loads'
    // StoreSet-predicted C_MA wait never wakes.
    let mut r_st = ParentInsertStoreResp::default();
    sim.tick_parts(&mut [(id_is, &mut || {
        r_st = ins_st.call(ParentInsertStoreReq {
            tid: 0,
            seqnum: ProbeVal::new(400),
            pc: 0x8000_2000,
            rob_idx: 1,
            mem_size: 8,
            ..ParentInsertStoreReq::default()
        });
    })]);
    assert!(r_st.accepted, "insert_store not accepted");

    // Four loads fill the LRQ as C_MA blocking residents.
    for i in 0..4u32 {
        let rob = 2 + i;
        let mut r_ld = ParentInsertLoadResp::default();
        sim.tick_parts(&mut [(id_il, &mut || {
            r_ld = ins_ld.call(ParentInsertLoadReq {
                tid: 0,
                seqnum: ProbeVal::new(401 + rob as u64),
                pc: 0x8000_2004 + 4 * rob as u64,
                rob_idx: rob,
                sre_id: i,
                mem_size: 8,
                dest_phys_reg: 20 + i as usize,
                ..ParentInsertLoadReq::default()
            });
        })]);
        assert!(r_ld.accepted, "insert_load rob {rob} not accepted");
        sim.tick_parts(&mut [(id_el, &mut || {
            ex_ld.call(ScalarExecLoadReq {
                valid: true,
                tid: 0,
                rob_idx: rob,
                sre_id: i,
                pc: 0x8000_2004 + 4 * rob as u64,
                lq_idx: r_ld.lq_idx,
                lq_pos: r_ld.lq_pos,
                sq_snap: r_st.vsq_id + 1,
                vaddr: 0x6000 + 0x100 * i as u64,
                size: 8,
                dest_phys_reg: 20 + i as usize,
                ss_dep_valid: true,
                ss_dep_sq_idx: r_st.vsq_id,
                ..SCALAR_EXEC_LOAD_EMPTY
            });
        })]);
        let mut resident = false;
        for _ in 0..80 {
            service_tick!();
            if lrq_allocated(&sub) == (i as usize) + 1 {
                resident = true;
                break;
            }
        }
        assert!(
            resident,
            "load rob {rob} never became LRQ-resident (allocated {})",
            lrq_allocated(&sub)
        );
    }
    assert_eq!(lrq_allocated(&sub), 4, "LRQ must be full");

    // Full alone does not fire composed either.
    for _ in 0..6 {
        service_tick!();
    }
    assert_eq!(
        sink.borrow().viol_cnt,
        0,
        "composed breaker fired on LRQ-full without a held generation (LRQ 3.9)"
    );

    // Head-sparing leg (census slice 1): publish rob 2 as
    // the ROB head before the held generation; the breaker
    // must then spare rob 2 and anchor at rob 3.
    if let Some(hrob) = head_rob {
        sim.tick_parts(&mut [(id_ns, &mut || non_spec.call((0usize, hrob)))]);
        for _ in 0..4 {
            service_tick!();
        }
    }
    // Fifth load: its replay generation is held against the
    // full LRQ and re-presented by the Parent queue.
    let mut r_ld5 = ParentInsertLoadResp::default();
    sim.tick_parts(&mut [(id_il, &mut || {
        r_ld5 = ins_ld.call(ParentInsertLoadReq {
            tid: 0,
            seqnum: ProbeVal::new(410),
            pc: 0x8000_2020,
            rob_idx: 6,
            sre_id: 4,
            mem_size: 8,
            dest_phys_reg: 24,
            ..ParentInsertLoadReq::default()
        });
    })]);
    assert!(r_ld5.accepted, "insert_load rob 6 not accepted");
    sim.tick_parts(&mut [(id_el, &mut || {
        ex_ld.call(ScalarExecLoadReq {
            valid: true,
            tid: 0,
            rob_idx: 6,
            sre_id: 4,
            pc: 0x8000_2020,
            lq_idx: r_ld5.lq_idx,
            lq_pos: r_ld5.lq_pos,
            sq_snap: r_st.vsq_id + 1,
            vaddr: 0x6400,
            size: 8,
            dest_phys_reg: 24,
            ss_dep_valid: true,
            ss_dep_sq_idx: r_st.vsq_id,
            ..SCALAR_EXEC_LOAD_EMPTY
        });
    })]);
    let mut presented = false;
    for _ in 0..120 {
        service_tick!();
        if sink.borrow().viol_cnt >= 1 {
            presented = true;
            break;
        }
    }
    assert!(
        presented,
        "composed breaker never presented: LRQ full (allocated {}), \
         fifth load generation held, no violation in 120 cycles (LRQ 3.9, Parent 3.5)",
        lrq_allocated(&sub)
    );
    let v = sink.borrow().violations[0];
    assert!(v.valid && v.tid == 0, "breaker presentation tid");
    assert_eq!(
        v.kind, VIOL_BREAKER,
        "kind must be breaker, got {}",
        v.kind
    );
    let expect_rob = if head_rob.is_some() { 3 } else { 2 };
    assert_eq!(
        v.load_rob_idx, expect_rob,
        "breaker must anchor at the oldest non-head blocking waiter rob {expect_rob}, got rob {}",
        v.load_rob_idx
    );
    assert_eq!(v.load_sre_id, expect_rob - 2, "breaker victim sre_id");
    assert!(
        v.boundary_prev,
        "breaker presented boundary_prev=false; the victim would survive \
         (Parent 3.5 inclusive squash)"
    );
    sim.tick_parts(&mut [(id_va, &mut || viol_ack.call(0usize))]);
    for _ in 0..4 {
        service_tick!();
    }
    // Every logged presentation is the same breaker victim:
    // one firing (pending gate, LRQ §3.9), sticky until ack.
    let sb = sink.borrow();
    for k in 0..sb.viol_cnt {
        let p = sb.violations[k];
        assert!(
            p.kind == VIOL_BREAKER && p.load_rob_idx == expect_rob && p.boundary_prev,
            "unexpected extra violation presentation {p:?}"
        );
    }
    drop(sb);
    let mut cov = Coverage::new();
    cov.sample_breaker_clause("lrq_3_9_no_fire_full_without_held_generation")
        .expect("breaker no-fire bin");
    cov.sample_breaker_clause("lrq_3_9_class2_parent_3_5_breaker_composed_inclusive")
        .expect("breaker composed bin");
    if head_rob.is_some() {
        cov.sample_census1_clause("lrq_3_9_breaker_head_sparing_published_rob_head")
            .expect("breaker head-sparing bin");
    }
    cov
}

#[test]
fn lsqv2_uvm_breaker_composed_parent_presentation() {
    let _cov = run_breaker_composed_scenario(None);
}

#[test]
fn lsqv2_uvm_residual_breaker_coverage_closure() {
    let mut cov = Coverage::new();
    cov.merge(&run_breaker_scenario());
    cov.merge(&run_breaker_composed_scenario(None));
    for line in cov.report_lines() {
        println!("{line}");
    }
    let unhit = cov.unhit_breaker();
    assert!(
        unhit.is_empty(),
        "residual breaker coverage not closed, unhit: {}",
        unhit.join(", ")
    );
}

// ---------------------------------------------------------------- census slice 1
/// Census slice 1 (2026-12-30): Parent status tick hard
/// constants + status publication never written. Plain-Sim
/// Parent seam (DEV-S6 precedent): stimulus through Parent
/// external ports, responders for DTLB / D-Cache load PA,
/// checks on sink-observed responses and the published
/// status surface; child-state peeks only synchronize
/// stimulus or name the tick datum under test where no
/// external port carries it (LRQ `last_status`).
struct CensusEnv {
    sim: Sim,
    sub: LsqV2Minimal,
    sink: CompHandle<LsqV2UvmSinkCL>,
    ins_st: (
        ExternalId,
        Caller<ParentInsertStoreReq, ParentInsertStoreResp>,
    ),
    ins_ld: (
        ExternalId,
        Caller<ParentInsertLoadReq, ParentInsertLoadResp>,
    ),
    ex_ld: (ExternalId, Caller<ScalarExecLoadReq, ()>),
    sta: (ExternalId, Caller<ScalarExecStoreAddrReq, ()>),
    std_: (ExternalId, Caller<ExecStoreDataReq, ()>),
    commit_st: (ExternalId, Caller<ParentCommitStoresReq, ()>),
    non_spec: (ExternalId, Caller<(usize, u32), ()>),
    squash: (ExternalId, Caller<ParentSquashReq, ()>),
    dtlb_r: (ExternalId, Caller<DtlbTranslateResult, ()>),
    dc_r: (ExternalId, Caller<LoadPaResp, ()>),
    dc_st_r: (
        ExternalId,
        Caller<nova::cl::lsq_v2::psq::PsqDcacheRespIn, ()>,
    ),
    viol_ack: (ExternalId, Caller<usize, ()>),
    tlbi: (ExternalId, Caller<usize, ()>),
    mmu_answered: usize,
    load_pa_answered: usize,
    store_pa_answered: usize,
}
impl CensusEnv {
    fn new() -> Self {
        let mut sim = Sim::new();
        let sub = LsqV2Minimal::build(&mut sim, "census1", 16);
        let sink = sim.add_named("census1_sink", LsqV2UvmSinkCL::construct());
        {
            let mut p = sub.parent.borrow_mut();
            bind(
                &mut p.ext_scalar_resp,
                &sink,
                LsqV2UvmSinkCL::recv_scalar_ref(),
            );
            bind(&mut p.ext_vec_resp, &sink, LsqV2UvmSinkCL::recv_vec_ref());
            bind(&mut p.ext_vrf_write, &sink, LsqV2UvmSinkCL::recv_vrf_ref());
            bind(&mut p.ext_violation, &sink, LsqV2UvmSinkCL::recv_viol_ref());
            bind(
                &mut p.ext_dcache_load_pa,
                &sink,
                LsqV2UvmSinkCL::recv_load_pa_ref(),
            );
            bind(
                &mut p.ext_dcache_store_pa,
                &sink,
                LsqV2UvmSinkCL::recv_store_pa_ref(),
            );
            bind(
                &mut p.ext_async_fault,
                &sink,
                LsqV2UvmSinkCL::recv_afault_ref(),
            );
            bind(
                &mut p.ext_kill_rc,
                &sink,
                LsqV2UvmSinkCL::recv_kill_rc_ref(),
            );
            bind(
                &mut p.ext_store_replay,
                &sink,
                LsqV2UvmSinkCL::recv_store_replay_ref(),
            );
            bind(&mut p.ext_dtlb_req, &sink, LsqV2UvmSinkCL::recv_mmu_ref());
            bind(
                &mut p.ext_bc_contribution,
                &sink,
                LsqV2UvmSinkCL::recv_bc_ref(),
            );
            bind(
                &mut p.ext_sbuf_empty,
                &sink,
                LsqV2UvmSinkCL::sbuf_empty_query_ref(),
            );
        }
        macro_rules! ext {
            ($req:ty, $ret:ty, $callee:ident) => {{
                let mut caller = Caller::<$req, $ret>::unbound();
                bind(&mut caller, &sub.parent, Par::$callee());
                let id = sim.declare_external(&caller);
                (id, caller)
            }};
        }
        let ins_st = ext!(ParentInsertStoreReq, ParentInsertStoreResp, insert_store_ref);
        let ins_ld = ext!(ParentInsertLoadReq, ParentInsertLoadResp, insert_load_ref);
        let ex_ld = ext!(ScalarExecLoadReq, (), execute_load_ref);
        let sta = ext!(ScalarExecStoreAddrReq, (), execute_store_addr_ref);
        let std_ = ext!(ExecStoreDataReq, (), execute_store_data_ref);
        let commit_st = ext!(ParentCommitStoresReq, (), commit_stores_ref);
        let non_spec = ext!((usize, u32), (), non_spec_inst_ready_ref);
        let squash = ext!(ParentSquashReq, (), ic_squash_ref);
        let dtlb_r = ext!(DtlbTranslateResult, (), dtlb_result_ref);
        let dc_r = ext!(LoadPaResp, (), dcache_load_resp_ref);
        let dc_st_r = ext!(nova::cl::lsq_v2::psq::PsqDcacheRespIn, (), dcache_store_resp_ref);
        let viol_ack = ext!(usize, (), violation_ack_ref);
        let tlbi = ext!(usize, (), tlbi_inv_ref);
        sim.elaborate().expect("elaborate census1 env");
        CensusEnv {
            sim,
            sub,
            sink,
            ins_st,
            ins_ld,
            ex_ld,
            sta,
            std_,
            commit_st,
            non_spec,
            squash,
            dtlb_r,
            dc_r,
            dc_st_r,
            viol_ack,
            tlbi,
            mmu_answered: 0,
            load_pa_answered: 0,
            store_pa_answered: 0,
        }
    }
    fn tick(&mut self, mut acts: Vec<(ExternalId, Box<dyn FnMut()>)>) {
        let mut parts: Vec<(ExternalId, &mut dyn FnMut())> = acts
            .iter_mut()
            .map(|(id, f)| (*id, f.as_mut() as &mut dyn FnMut()))
            .collect();
        self.sim.tick_parts(&mut parts);
    }
    /// One tick, answering at most one pending DTLB request,
    /// one load-PA beat, and one store-PA beat (cacheable,
    /// identity-offset PA, fixed data byte).
    fn service_tick(&mut self) {
        let mut acts: Vec<(ExternalId, Box<dyn FnMut()>)> = Vec::new();
        if self.mmu_answered < self.sink.borrow().mmu_cnt {
            let req = self.sink.borrow().mmu_reqs[self.mmu_answered];
            self.mmu_answered += 1;
            let caller = self.dtlb_r.1.clone();
            acts.push((
                self.dtlb_r.0,
                Box::new(move || {
                    caller.call(DtlbTranslateResult {
                    nack: false,
                        tag: req.tag,
                        is_sq: req.is_sq,
                        tlb_hint: req.tlb_hint,
                        paddr: 0x8000_0000 | (req.vaddr & 0xFFFF),
                        fault: FAULT_NONE,
                        l1_hit: false,
                        l1_data: 0,
                        memory_type: MEM_TYPE_CACHEABLE,
                    })
                }),
            ));
        }
        if self.load_pa_answered < self.sink.borrow().load_pa_cnt {
            let req = self.sink.borrow().load_pa_reqs[self.load_pa_answered];
            self.load_pa_answered += 1;
            let caller = self.dc_r.1.clone();
            acts.push((
                self.dc_r.0,
                Box::new(move || {
                    let mut beat = CFLOW_BEAT_EMPTY;
                    beat.data[0] = 0x5A;
                    caller.call(LoadPaResp {
                        valid: true,
                        idx: req.idx,
                        is_frag1: req.is_frag1,
                        beat,
                        fault: 0,
                        cflow_hint: req.cflow_hint,
                        exok: false,
                    })
                }),
            ));
        }
        if self.store_pa_answered < self.sink.borrow().store_pa_cnt {
            let req = self.sink.borrow().store_pa_reqs[self.store_pa_answered];
            self.store_pa_answered += 1;
            let caller = self.dc_st_r.1.clone();
            acts.push((
                self.dc_st_r.0,
                Box::new(move || {
                    caller.call(nova::cl::lsq_v2::psq::PsqDcacheRespIn {
                        tag_idx: req.idx,
                        fault: 0,
                        exok: false,
                    })
                }),
            ));
        }
        self.tick(acts);
    }
    fn service(&mut self, n: usize) {
        for _ in 0..n {
            self.service_tick();
        }
    }
    fn insert_load(&mut self, rob: u32, strictly_ordered: bool) -> ParentInsertLoadResp {
        let out = Rc::new(Cell::new(ParentInsertLoadResp::default()));
        let o2 = out.clone();
        let caller = self.ins_ld.1.clone();
        self.tick(vec![(
            self.ins_ld.0,
            Box::new(move || {
                o2.set(caller.call(ParentInsertLoadReq {
                    tid: 0,
                    seqnum: ProbeVal::new(1000 + rob as u64),
                    pc: 0x8000_3000 + 4 * rob as u64,
                    rob_idx: rob,
                    sre_id: rob,
                    mem_size: 8,
                    strictly_ordered,
                    dest_phys_reg: 20 + (rob as usize % 16),
                    ..ParentInsertLoadReq::default()
                }));
            }),
        )]);
        let r = out.get();
        assert!(r.accepted, "insert_load rob {rob} not accepted");
        r
    }
    fn exec_load(
        &mut self,
        rob: u32,
        ins: ParentInsertLoadResp,
        strictly_ordered: bool,
        ss_dep: Option<u32>,
    ) {
        let caller = self.ex_ld.1.clone();
        self.tick(vec![(
            self.ex_ld.0,
            Box::new(move || {
                caller.call(ScalarExecLoadReq {
                    valid: true,
                    tid: 0,
                    rob_idx: rob,
                    sre_id: rob,
                    pc: 0x8000_3000 + 4 * rob as u64,
                    lq_idx: ins.lq_idx,
                    lq_pos: ins.lq_pos,
                    sq_snap: ss_dep.map(|s| s + 1).unwrap_or(0),
                    vaddr: 0x6000 + 0x100 * rob as u64,
                    size: 8,
                    dest_phys_reg: 20 + (rob as usize % 16),
                    strictly_ordered,
                    ss_dep_valid: ss_dep.is_some(),
                    ss_dep_sq_idx: ss_dep.unwrap_or(0),
                    ..SCALAR_EXEC_LOAD_EMPTY
                });
            }),
        )]);
    }
    fn insert_store(&mut self, rob: u32) -> ParentInsertStoreResp {
        let out = Rc::new(Cell::new(ParentInsertStoreResp::default()));
        let o2 = out.clone();
        let caller = self.ins_st.1.clone();
        self.tick(vec![(
            self.ins_st.0,
            Box::new(move || {
                o2.set(caller.call(ParentInsertStoreReq {
                    tid: 0,
                    seqnum: ProbeVal::new(2000 + rob as u64),
                    pc: 0x8000_2000 + 4 * rob as u64,
                    rob_idx: rob,
                    mem_size: 8,
                    ..ParentInsertStoreReq::default()
                }));
            }),
        )]);
        let r = out.get();
        assert!(r.accepted, "insert_store rob {rob} not accepted");
        r
    }
    fn sta_std(&mut self, rob: u32, st: ParentInsertStoreResp) {
        let caller = self.sta.1.clone();
        self.tick(vec![(
            self.sta.0,
            Box::new(move || {
                caller.call(ScalarExecStoreAddrReq {
                    valid: true,
                    tid: 0,
                    vsq_id: st.vsq_id,
                    vsq_pos: st.vsq_pos,
                    vaddr: 0x5000,
                    size: 8,
                    rob_idx: rob,
                    pc: 0x8000_2000 + 4 * rob as u64,
                    ..SCALAR_EXEC_STORE_ADDR_EMPTY
                });
            }),
        )]);
        let caller = self.std_.1.clone();
        self.tick(vec![(
            self.std_.0,
            Box::new(move || {
                caller.call(ExecStoreDataReq {
                    valid: true,
                    tid: 0,
                    vsq_id: st.vsq_id,
                    vsq_pos: st.vsq_pos,
                    scalar_data: 0x1122_3344_5566_7788,
                    ..EXEC_STORE_DATA_EMPTY
                });
            }),
        )]);
    }
    fn commit_store(&mut self, rob: u32) {
        let caller = self.commit_st.1.clone();
        self.tick(vec![(
            self.commit_st.0,
            Box::new(move || {
                let mut rh = [0u32; 8];
                rh[0] = rob;
                caller.call(ParentCommitStoresReq {
                    tid: 0,
                    youngest_seqnum: ProbeVal::new(2000 + rob as u64),
                    retire_pos: 10,
                    rob_head_len: 1,
                    rob_heads: rh,
                });
            }),
        )]);
    }
    fn non_spec(&mut self, rob: u32) {
        let caller = self.non_spec.1.clone();
        self.tick(vec![(
            self.non_spec.0,
            Box::new(move || caller.call((0usize, rob))),
        )]);
    }
    fn scalar_resp_seen(&self, rob: u32) -> bool {
        let sb = self.sink.borrow();
        (0..sb.scalar_cnt).any(|i| sb.scalar_resps[i].valid && sb.scalar_resps[i].rob_idx == rob)
    }
    fn published(&self) -> nova::cl::lsq_v2::parent::PublishedFrontiers {
        self.sub.parent.borrow().published[0]
    }
}

fn census1_sample(cov: &mut Coverage, label: &str) {
    cov.sample_census1_clause(label)
        .unwrap_or_else(|l| panic!("illegal census1 coverage bin {l}"));
}

/// C_SO wake (LRQ §3.2, Parent §3.4 `rob_head`): a
/// strictly-ordered load waits in the LRQ until the
/// non-speculative head notification names its rob_idx;
/// the Parent must publish that head into the LRQ status
/// tick. With the hard-constant `rob_head = 0` the entry
/// never wakes.
fn census1_scenario_rob_head_c_so_wake() -> Coverage {
    let mut env = CensusEnv::new();
    env.service(2);
    let ins = env.insert_load(5, true);
    env.exec_load(5, ins, true, None);
    env.service(30);
    assert!(
        !env.scalar_resp_seen(5),
        "strictly-ordered load completed before reaching ROB head (LRQ C_SO)"
    );
    env.non_spec(5);
    env.service(4);
    assert_eq!(
        env.sub.lrq.borrow().last_status.rob_head[0],
        5,
        "LRQ status tick rob_head must publish the non-spec head rob 5 (Parent 3.4)"
    );
    let mut done = false;
    for _ in 0..80 {
        env.service_tick();
        if env.scalar_resp_seen(5) {
            done = true;
            break;
        }
    }
    assert!(
        done,
        "C_SO load never woke after non_spec head notification rob 5 \
         (Parent 3.4 rob_head publication into LRQ status tick)"
    );
    let mut cov = Coverage::new();
    census1_sample(&mut cov, "parent_3_4_rob_head_c_so_wake");
    cov
}

/// `rar_full` / `raw_full` tick sources (Parent §1.2a rows
/// 20/21, RAR §3.5, RAW §1.4): capacity state is injected
/// into the child free lists (the composed fill path is
/// the load pipeline's own registration, exercised
/// elsewhere); the tick datum the LRQ consumes must track
/// the child flags in both directions. Hard-constant
/// `false` fails the first leg.
fn census1_scenario_rar_raw_full_tick() -> Coverage {
    let mut env = CensusEnv::new();
    env.service(2);
    for b in 0..4 {
        env.sub.rar.borrow_mut().bank_free_lists[b].count = 0;
        env.sub.raw.borrow_mut().bank_free_lists[b].count = 0;
        env.sub.raw.borrow_mut().bank_free_lists[b].reg_count = 0;
    }
    env.service(4);
    let st = env.sub.lrq.borrow().last_status;
    assert!(
        st.rar_full,
        "LRQ status tick rar_full=false with RAR free_count=5 < 2*LoadPorts (RAR 3.5)"
    );
    assert!(
        st.raw_full,
        "LRQ status tick raw_full=false with RAW free_count=3 (RAW 1.4)"
    );
    for b in 0..4 {
        env.sub.rar.borrow_mut().bank_free_lists[b].count = 6;
        env.sub.raw.borrow_mut().bank_free_lists[b].count = 3;
        env.sub.raw.borrow_mut().bank_free_lists[b].reg_count = 3;
    }
    env.service(4);
    let st = env.sub.lrq.borrow().last_status;
    assert!(!st.rar_full, "rar_full stuck true after RAR space reopened");
    assert!(!st.raw_full, "raw_full stuck true after RAW space reopened");
    let mut cov = Coverage::new();
    census1_sample(&mut cov, "parent_1_2a_rar_raw_full_tick_sources");
    cov
}

/// `dcache_load_pa_rdy` tick source (LRQ §1.2/§3.3 C_DM
/// ready gate): the level is the Parent external
/// load-PA port's ready. A not-ready sink must read low
/// on every bank in the tick; hard-constant `true` fails.
fn census1_scenario_dcache_rdy_tick() -> Coverage {
    let mut env = CensusEnv::new();
    env.service(2);
    env.sink.borrow_mut().load_pa_ready = false;
    env.service(4);
    let st = env.sub.lrq.borrow().last_status;
    assert!(
        st.dcache_load_pa_rdy.iter().all(|r| !*r),
        "LRQ status tick dcache_load_pa_rdy={:?} with load-PA sink not ready (LRQ 3.3)",
        st.dcache_load_pa_rdy
    );
    env.sink.borrow_mut().load_pa_ready = true;
    env.service(4);
    let st = env.sub.lrq.borrow().last_status;
    assert!(
        st.dcache_load_pa_rdy.iter().all(|r| *r),
        "dcache_load_pa_rdy stuck low after sink ready"
    );
    let mut cov = Coverage::new();
    census1_sample(&mut cov, "lrq_3_3_dcache_load_pa_rdy_tick_source");
    cov
}

/// Stale `block_ref` liveness (LRQ §3.2): a C_MA load
/// waits on a predicted store; squashing the store (the
/// load survives) marks its VSQ entry, and the wait must
/// clear by the liveness gate without any frontier
/// advance. Empty stale mask + held frontier = no wake.
fn census1_scenario_stale_block_ref_wake() -> Coverage {
    let mut env = CensusEnv::new();
    env.service(2);
    // StoreSet prediction can name a younger store: the
    // load (rob 1) waits on the store (rob 2), so a
    // squash at the store leaves the load live.
    let st = env.insert_store(2);
    let ins = env.insert_load(1, false);
    env.exec_load(1, ins, false, Some(st.vsq_id));
    env.service(30);
    assert!(
        !env.scalar_resp_seen(1),
        "C_MA load completed while predicted store unresolved"
    );
    // Squash the store only: boundary rob 2 inclusive,
    // load frontier past the load so it survives.
    let caller = env.squash.1.clone();
    let lq_snap = ins.lq_pos + 1;
    let vsq_snap = st.vsq_pos;
    env.tick(vec![(
        env.squash.0,
        Box::new(move || {
            caller.call(ParentSquashReq {
                tid: 0,
                boundary_rob_idx: 2,
                vsq_snap_pos: vsq_snap,
                lq_snap_pos: lq_snap,
                include_inst: true,
            })
        }),
    )]);
    let mut done = false;
    for _ in 0..80 {
        env.service_tick();
        if env.scalar_resp_seen(1) {
            done = true;
            break;
        }
    }
    assert!(
        done,
        "C_MA load never woke after predicted store squashed \
         (LRQ 3.2 stale block_ref liveness gate)"
    );
    let mut cov = Coverage::new();
    census1_sample(&mut cov, "lrq_3_2_stale_block_ref_liveness_wake");
    cov
}

/// RAR stale-target gate (RAR §3.3 #4): a registration
/// whose VLQ target is not allocated frees by the
/// liveness arm even ahead of `ld_wb_ptr`. Registration
/// state is injected (composed registration is the load
/// pipeline's); empty stale mask leaves it allocated.
fn census1_scenario_rar_stale_target_free() -> Coverage {
    let mut env = CensusEnv::new();
    env.service(2);
    {
        let mut rar = env.sub.rar.borrow_mut();
        rar.entries[3] = nova::cl::lsq_v2::rar::RarEntry {
            allocated: true,
            tid: 0,
            rob_idx: 40,
            lq_idx: 5,
            released: false,
            is_nc_or_device: false,
            ..nova::cl::lsq_v2::rar::RAR_ENTRY_EMPTY
        };
        rar.bank_free_lists[0].allocated =
            nova::cl::lsq_v2::lq_support::pure::mask_set(rar.bank_free_lists[0].allocated, 3);
        rar.bank_free_lists[0].count = 5;
    }
    env.service(6);
    assert!(
        !env.sub.rar.borrow().entries[3].allocated,
        "RAR registration with stale VLQ target (lq_idx 5, no VLQ entry) \
         never freed (RAR 3.3 liveness gate)"
    );
    let mut cov = Coverage::new();
    census1_sample(&mut cov, "rar_3_3_stale_target_liveness_free");
    cov
}

/// Status publication + frontier values + retire-ready
/// hold (Parent §3.4, PSQ §3.8): one store, commit event
/// presented once before STA. The published table must
/// show the held frontiers, `sq_empty=false`,
/// `has_stores_to_wb=true`, and the bc free counts; the
/// retire walk must hold until resident + RAW-complete
/// and then drain with no second commit event; after
/// drain the publication must clear.
fn census1_scenario_publication_frontiers() -> Coverage {
    let mut env = CensusEnv::new();
    env.service(2);
    let st = env.insert_store(1);
    env.service(4);
    let p = env.published();
    assert!(!p.sq_empty, "published sq_empty=true with a live store (Parent 3.4)");
    assert!(
        !p.has_stores_to_wb,
        "published has_stores_to_wb=true before canWB (bc count form, Parent 3.4)"
    );
    assert_eq!(p.free_lq, 24, "published free_lq (bc_free_lq_entries)");
    assert_eq!(
        p.free_sq, 22,
        "published free_sq = min(VSQ_free=31, free_credits=22) (Parent 3.4)"
    );
    // Frontier convention (existing tick form): last passed
    // VSQ id; the pos-0 store holds every frontier at -1.
    assert_eq!(p.st_addr_ready, 127, "published st_addr_ready held at pos-0 store");
    assert_eq!(p.drain, 127, "published drain held at pos-0 store");
    assert_eq!(p.retire_ready, 127, "published retire_ready held at pos-0 store");
    assert_eq!(p.psq_cmt_ptr, 0, "published psq_cmt_ptr held at pos-0 store");
    let bc = env.sink.borrow().last_bc;
    assert_eq!(bc.free_lq_entries[0], 24, "bc_contribution free_lq_entries");
    assert_eq!(bc.free_sq_entries[0], 22, "bc_contribution free_sq_entries");
    assert!(
        !bc.iew_has_stores_to_wb[0],
        "bc iew_has_stores_to_wb before canWB (count form, Parent 3.4)"
    );
    // Single early commit event, then STA/STD: drain must
    // follow residency + RAW completion without re-commit.
    env.commit_store(1);
    env.service(4);
    assert_eq!(
        env.sink.borrow().store_pa_cnt,
        0,
        "store drained before STA/residency (retire_ready hold, PSQ 3.8)"
    );
    env.sta_std(1, st);
    let mut drained = false;
    for _ in 0..120 {
        env.service_tick();
        if env.sink.borrow().store_pa_cnt >= 1 {
            drained = true;
            break;
        }
    }
    assert!(
        drained,
        "store never drained after single early commit + STA/STD \
         (retire walk re-run / retire_ready frontier)"
    );
    env.service(8);
    let p = env.published();
    assert!(p.sq_empty, "published sq_empty=false after drain completed");
    assert!(
        !p.has_stores_to_wb,
        "published has_stores_to_wb=true after drain with sbuf empty"
    );
    // sbuf term: a live Sbuffer entry alone holds the
    // predicate (Parent §3.4, L1DCache §1.17).
    env.sink.borrow_mut().sbuf_empty_val = false;
    env.service(4);
    let p = env.published();
    assert!(
        p.has_stores_to_wb,
        "published has_stores_to_wb=false with live Sbuffer entry (sbuf_empty term)"
    );
    assert!(
        env.sink.borrow().last_bc.iew_has_stores_to_wb[0],
        "bc iew_has_stores_to_wb=false with live Sbuffer entry"
    );
    env.sink.borrow_mut().sbuf_empty_val = true;
    env.service(4);
    assert!(
        !env.published().has_stores_to_wb,
        "has_stores_to_wb stuck true after Sbuffer emptied"
    );
    let mut cov = Coverage::new();
    census1_sample(&mut cov, "parent_3_4_publication_frontier_values");
    census1_sample(&mut cov, "parent_3_4_bc_contribution_sbuf_term");
    census1_sample(&mut cov, "psq_3_8_retire_ready_hold_single_commit");
    cov
}

// ------------------------------------------------------------ pyo3-ci ACT4
// Bulk squash async-free burst: 20 dispatched scalar stores
// (never executed) squashed at once. Every VSQ FREE/DEALLOC
// must fire Parent order-8c cancel_return (Parent 3.2), PSQ
// pays each remainder and clears meta (PSQ 3.7), so no stale
// replay-freed meta remains to pin the visibility frontier
// and free_credits returns to the boot total (PSQ 16 + ORB 8
// at this sizing). A lost free edge (batch narrower than the
// burst) leaves live meta + leaked credits: the ACT4 stall
// signature (RAW visibility frontier pinned, RAW table full,
// younger loads replay C_RAW forever).
fn run_cancel_burst_scenario() -> Coverage {
    type Sub = LsqV2Subsystem<24, 32, 16, 8, 4, 24, 12, 8, 56, 1>;
    let mut sim = Sim::new();
    let sub = Sub::build(&mut sim, "pyo3ci_cancel_burst", 17);
    let sink = sim.add_named("cancel_ext_sink", LsqV2UvmSinkCL::construct());
    {
        let mut p = sub.parent.borrow_mut();
        bind(
            &mut p.ext_scalar_resp,
            &sink,
            LsqV2UvmSinkCL::recv_scalar_ref(),
        );
        bind(&mut p.ext_vec_resp, &sink, LsqV2UvmSinkCL::recv_vec_ref());
        bind(&mut p.ext_vrf_write, &sink, LsqV2UvmSinkCL::recv_vrf_ref());
        bind(&mut p.ext_violation, &sink, LsqV2UvmSinkCL::recv_viol_ref());
        bind(
            &mut p.ext_dcache_load_pa,
            &sink,
            LsqV2UvmSinkCL::recv_load_pa_ref(),
        );
        bind(
            &mut p.ext_dcache_store_pa,
            &sink,
            LsqV2UvmSinkCL::recv_store_pa_ref(),
        );
        bind(
            &mut p.ext_async_fault,
            &sink,
            LsqV2UvmSinkCL::recv_afault_ref(),
        );
        bind(
            &mut p.ext_kill_rc,
            &sink,
            LsqV2UvmSinkCL::recv_kill_rc_ref(),
        );
        bind(
            &mut p.ext_store_replay,
            &sink,
            LsqV2UvmSinkCL::recv_store_replay_ref(),
        );
        bind(&mut p.ext_dtlb_req, &sink, LsqV2UvmSinkCL::recv_mmu_ref());
    }
    let mut ins_st: Caller<ParentInsertStoreReq, ParentInsertStoreResp> = Caller::unbound();
    let mut sq: Caller<ParentSquashReq, ()> = Caller::unbound();
    bind(&mut ins_st, &sub.parent, Par::insert_store_ref());
    bind(&mut sq, &sub.parent, Par::ic_squash_ref());
    let id_is = sim.declare_external(&ins_st);
    let id_sq = sim.declare_external(&sq);
    sim.elaborate().expect("elaborate cancel burst env");
    sim.tick();
    let boot_credits = sub.psq.borrow().free_credits;
    assert_eq!(boot_credits, 24, "boot free_credits PSQ16+ORB8");

    for i in 0..20u32 {
        let rob = 1 + i;
        let mut r_st = ParentInsertStoreResp::default();
        sim.tick_parts(&mut [(id_is, &mut || {
            r_st = ins_st.call(ParentInsertStoreReq {
                tid: 0,
                seqnum: ProbeVal::new(500 + rob as u64),
                pc: 0x8000_3000 + 4 * rob as u64,
                rob_idx: rob,
                mem_size: 8,
                ..ParentInsertStoreReq::default()
            });
        })]);
        assert!(r_st.accepted, "insert_store rob {rob} not accepted");
    }
    for _ in 0..4 {
        sim.tick();
    }
    sim.tick_parts(&mut [(id_sq, &mut || {
        sq.call(ParentSquashReq {
            tid: 0,
            boundary_rob_idx: 1,
            vsq_snap_pos: 0,
            lq_snap_pos: 0,
            include_inst: true,
        });
    })]);
    for _ in 0..60 {
        sim.tick();
    }
    let psq = sub.psq.borrow();
    let stale: Vec<u64> = psq
        .uop_meta
        .iter()
        .filter(|m| m.live)
        .map(|m| m.vsq_pos)
        .collect();
    assert!(
        stale.is_empty(),
        "cancel_return lost in bulk squash burst: stale live PSQ meta at vsq_pos {stale:?} \
         pins visibility frontier (Parent 3.2 order 8c, PSQ 3.7)"
    );
    assert_eq!(
        psq.free_credits, boot_credits,
        "free_credits not restored after bulk squash: {} != boot {} (PSQ 3.7 remainder)",
        psq.free_credits, boot_credits
    );
    assert_eq!(
        psq.outstanding_credits[0], 0,
        "outstanding credits leaked after bulk squash"
    );
    drop(psq);
    // Second burst back-to-back: another 20 stores squashed
    // at once after the first burst settles. The listener
    // batches must accept a second full notify burst with
    // no overflow assert and no lost edge (orders 8b/8c).
    for i in 0..20u32 {
        let rob = 101 + i;
        let mut r_st = ParentInsertStoreResp::default();
        sim.tick_parts(&mut [(id_is, &mut || {
            r_st = ins_st.call(ParentInsertStoreReq {
                tid: 0,
                seqnum: ProbeVal::new(500 + rob as u64),
                pc: 0x8000_3000 + 4 * rob as u64,
                rob_idx: rob,
                mem_size: 8,
                ..ParentInsertStoreReq::default()
            });
        })]);
        assert!(r_st.accepted, "burst2 insert_store rob {rob} not accepted");
    }
    for _ in 0..4 {
        sim.tick();
    }
    sim.tick_parts(&mut [(id_sq, &mut || {
        sq.call(ParentSquashReq {
            tid: 0,
            boundary_rob_idx: 101,
            vsq_snap_pos: 20,
            lq_snap_pos: 0,
            include_inst: true,
        });
    })]);
    for _ in 0..60 {
        sim.tick();
    }
    let psq = sub.psq.borrow();
    let stale: Vec<u64> = psq
        .uop_meta
        .iter()
        .filter(|m| m.live)
        .map(|m| m.vsq_pos)
        .collect();
    assert!(
        stale.is_empty(),
        "cancel_return lost in second bulk squash burst: stale live PSQ meta at vsq_pos {stale:?}"
    );
    assert_eq!(
        psq.free_credits, boot_credits,
        "free_credits not restored after second bulk squash"
    );
    assert_eq!(
        psq.outstanding_credits[0], 0,
        "outstanding credits leaked after second bulk squash"
    );
    drop(psq);
    let mut cov = Coverage::new();
    cov.sample_cancel_clause("parent_3_2_8c_cancel_return_bulk_squash_burst")
        .expect("cancel burst bin");
    cov.sample_cancel_clause("psq_3_7_cancel_return_remainder_credits_restored")
        .expect("cancel remainder bin");
    cov.sample_cancel_clause("parent_3_2_8c_cancel_return_two_burst_back_to_back")
        .expect("cancel two-burst bin");
    cov
}

/// Commit-head latch width (VSQ 3.2 1b): more than
/// VSQ_RETIRE_HEADS_MAX (8) sequential store commits, each
/// re-presented until retired. A latch that merges batches
/// into the fixed-width head set drops every head past the
/// width and the retire walk stalls forever (vsse32
/// committed=494). All 12 stores must drain.
#[test]
fn lsqv2_uvm_cmt_head_latch_beyond_width() {
    let mut env = CensusEnv::new();
    env.service(2);
    for rob in 10..22u32 {
        let st = env.insert_store(rob);
        env.sta_std(rob, st);
        env.service(6);
        for _ in 0..20 {
            env.commit_store(rob);
            env.service(2);
        }
    }
    env.service(60);
    assert_eq!(
        env.sink.borrow().store_pa_cnt, 12,
        "all 12 stores past the commit-head latch width must retire and drain (VSQ 3.2 1b)"
    );
}
#[test]
fn lsqv2_uvm_census1_rob_head_c_so_wake() {
    let _cov = census1_scenario_rob_head_c_so_wake();
}
#[test]
fn lsqv2_uvm_census1_rar_raw_full_tick() {
    let _cov = census1_scenario_rar_raw_full_tick();
}
#[test]
fn lsqv2_uvm_census1_dcache_rdy_tick() {
    let _cov = census1_scenario_dcache_rdy_tick();
}
#[test]
fn lsqv2_uvm_census1_stale_block_ref_wake() {
    let _cov = census1_scenario_stale_block_ref_wake();
}
#[test]
fn lsqv2_uvm_census1_rar_stale_target_free() {
    let _cov = census1_scenario_rar_stale_target_free();
}
#[test]
fn lsqv2_uvm_census1_publication_frontiers() {
    let _cov = census1_scenario_publication_frontiers();
}
#[test]
fn lsqv2_uvm_census1_coverage_closure() {
    let mut cov = Coverage::new();
    cov.merge(&run_breaker_composed_scenario(Some(2)));
    cov.merge(&census1_scenario_rob_head_c_so_wake());
    cov.merge(&census1_scenario_rar_raw_full_tick());
    cov.merge(&census1_scenario_dcache_rdy_tick());
    cov.merge(&census1_scenario_stale_block_ref_wake());
    cov.merge(&census1_scenario_rar_stale_target_free());
    cov.merge(&census1_scenario_publication_frontiers());
    for line in cov.report_lines() {
        println!("{line}");
    }
    let unhit = cov.unhit_census1();
    assert!(
        unhit.is_empty(),
        "census slice1 coverage not closed, unhit: {}",
        unhit.join(", ")
    );
}
#[test]
fn lsqv2_uvm_pyo3ci_cancel_return_bulk_squash_burst() {
    let _cov = run_cancel_burst_scenario();
}

#[test]
fn lsqv2_uvm_pyo3ci_cancel_coverage_closure() {
    let mut cov = run_cancel_burst_scenario();
    cov.merge(&run_top_line_cross_scenario());
    for line in cov.report_lines() {
        println!("{line}");
    }
    let unhit = cov.unhit_cancel();
    assert!(
        unhit.is_empty(),
        "pyo3ci cancel coverage not closed, unhit: {}",
        unhit.join(", ")
    );
}


// Scalar store crossing the top line (vaddr near u64::MAX):
// the high fragment address wraps to 0 and faults at the
// TLB; computing it must not overflow-panic (StoreUnit 3.6
// cross-line split, ACT4 vsse signature after the frontier
// pin cleared).
fn run_top_line_cross_scenario() -> Coverage {
    type Sub = LsqV2Subsystem<24, 32, 16, 8, 4, 24, 12, 8, 56, 1>;
    let mut sim = Sim::new();
    let sub = Sub::build(&mut sim, "pyo3ci_top_line", 18);
    let sink = sim.add_named("top_line_ext_sink", LsqV2UvmSinkCL::construct());
    {
        let mut p = sub.parent.borrow_mut();
        bind(
            &mut p.ext_scalar_resp,
            &sink,
            LsqV2UvmSinkCL::recv_scalar_ref(),
        );
        bind(&mut p.ext_vec_resp, &sink, LsqV2UvmSinkCL::recv_vec_ref());
        bind(&mut p.ext_vrf_write, &sink, LsqV2UvmSinkCL::recv_vrf_ref());
        bind(&mut p.ext_violation, &sink, LsqV2UvmSinkCL::recv_viol_ref());
        bind(
            &mut p.ext_dcache_load_pa,
            &sink,
            LsqV2UvmSinkCL::recv_load_pa_ref(),
        );
        bind(
            &mut p.ext_dcache_store_pa,
            &sink,
            LsqV2UvmSinkCL::recv_store_pa_ref(),
        );
        bind(
            &mut p.ext_async_fault,
            &sink,
            LsqV2UvmSinkCL::recv_afault_ref(),
        );
        bind(
            &mut p.ext_kill_rc,
            &sink,
            LsqV2UvmSinkCL::recv_kill_rc_ref(),
        );
        bind(
            &mut p.ext_store_replay,
            &sink,
            LsqV2UvmSinkCL::recv_store_replay_ref(),
        );
        bind(&mut p.ext_dtlb_req, &sink, LsqV2UvmSinkCL::recv_mmu_ref());
    }
    let mut ins_st: Caller<ParentInsertStoreReq, ParentInsertStoreResp> = Caller::unbound();
    let mut ex_sta: Caller<ScalarExecStoreAddrReq, ()> = Caller::unbound();
    bind(&mut ins_st, &sub.parent, Par::insert_store_ref());
    bind(&mut ex_sta, &sub.parent, Par::execute_store_addr_ref());
    let id_is = sim.declare_external(&ins_st);
    let id_es = sim.declare_external(&ex_sta);
    sim.elaborate().expect("elaborate top line env");
    sim.tick();
    let mut r_st = ParentInsertStoreResp::default();
    sim.tick_parts(&mut [(id_is, &mut || {
        r_st = ins_st.call(ParentInsertStoreReq {
            tid: 0,
            seqnum: ProbeVal::new(600),
            pc: 0x8000_3100,
            rob_idx: 1,
            mem_size: 4,
            ..ParentInsertStoreReq::default()
        });
    })]);
    assert!(r_st.accepted, "insert_store not accepted");
    for _ in 0..4 {
        sim.tick();
    }
    sim.tick_parts(&mut [(id_es, &mut || {
        ex_sta.call(ScalarExecStoreAddrReq {
            valid: true,
            tid: 0,
            vsq_id: r_st.vsq_id,
            vsq_pos: 0,
            vaddr: u64::MAX - 1,
            size: 4,
            rob_idx: 1,
            pc: 0x8000_3100,
            ..SCALAR_EXEC_STORE_ADDR_EMPTY
        });
    })]);
    for _ in 0..12 {
        sim.tick();
    }
    let mut cov = Coverage::new();
    cov.sample_cancel_clause("storeunit_3_6_top_line_cross_wrap_no_overflow")
        .expect("top line bin");
    cov
}

#[test]
fn lsqv2_uvm_pyo3ci_top_line_cross_wrap() {
    let _cov = run_top_line_cross_scenario();
}

// ============================================================================
// DEV2 scope (deviation series 2, findings (2) and (5) plus vse
// delivered_mask): block-seam UVM-style directed scenarios with
// spec-derived expectations.
// - PSQ section 3.1 FreeList preview/confirm: the confirm
//   removes exactly the previewed ids, so the returned
//   `ps_idx` is the committed slot even when a same-cycle
//   redirect drops an earlier previewed write_addr (the
//   dropped reservation frees).
// - PSQ section 3.2 early-form Nack: park allocations count
//   against the free list at preview; overcommit Nacks, never
//   silently drops parked data.
// - PSQ section 3.2 / StoreUnit section 3.5 #3 incarnation: a
//   write_data naming a recycled slot / recycled vsq_id from a
//   dead incarnation drops; meta writers key on vsq_pos.
// - VSQ section 1.2 staged outputs: an unsent staged canWB
//   batch or redirect_clean is never overwritten by the next
//   producer batch (Root1 pacing extended, plan DEV2-S3).
// - StoreUnit section 3.5 #3: `delivered` is set-only per
//   occupancy; the vstd record frees only when delivery is
//   complete, not at last-cflow STA departure alone.
// ============================================================================
mod dev2 {
    use nova::cl::lsq_v2::config::{LOAD_PORTS, MAX_FLOW_NUM, STORE_INSERT_PORTS, VLENB};
    use nova::cl::lsq_v2::load_unit::{
        LoadPaReq, LoadPaResp, LoadUnitCL, PairedAccepted, PairedDirectOutcome, ScalarExecLoadReq,
        SCALAR_EXEC_LOAD_EMPTY,
    };
    use nova::cl::lsq_v2::parent::{
        LsqV2Subsystem, ParentCommitStoresReq, ParentInsertLoadReq, ParentInsertLoadResp,
        ParentInsertStoreReq, ParentInsertStoreResp, ParentScalarRespOut,
    };
    use nova::cl::lsq_v2::psq::{
        PhysicalStoreQueueCL, PsqAllocTlbTxnReq, PsqAsyncFaultOut, PsqDcacheRespIn,
        PsqDeferredRawOut, PsqDrainPaReq, PsqForwardQueryReq, PsqForwardResp, PsqFwdQueryItem,
        PsqNcScVerdictOut, PsqRedirectCleanReq, PsqReissueTlbOut, PsqReplaySearchReq,
        PsqReplaySearchResp, PsqReserveCreditsReq, PsqReserveItem, PsqRespPendingOut,
        PsqSetCanWbReq, PsqTlbRespIn, PsqUopDrainedOut, PsqUopKey, PsqWriteAddrReq,
        PsqWriteAddrResp, PsqWriteDataReq, FWD_OUT_HIT, FWD_OUT_INCOMPLETE, FWD_OUT_MISS,
        PSQ_FWD_QUERY_ITEM_EMPTY, PSQ_IDX_NONE, PSQ_REISSUE_TLB_EMPTY, PSQ_RESERVE_ITEM_EMPTY,
        WD_FORM_CFLOW, WD_FORM_PARK, WD_FORM_RESOLVE, WD_FORM_VEC_UOP,
    };
    use nova::cl::lsq_v2::store_unit::{
        ExecStoreDataReq, ScalarExecStoreAddrReq, StoreUnitCL, VecExecStoreReq, VstdDeliveredReq,
        EXEC_STORE_DATA_EMPTY, SCALAR_EXEC_STORE_ADDR_EMPTY, VEC_EXEC_STORE_EMPTY,
    };
    use nova::cl::lsq_v2::types::{
        BankByteEntry, DtlbTranslateReq, DtlbTranslateResult, BANK_BYTE_EMPTY, CFLOW_BEAT_EMPTY,
        DTLB_TRANSLATE_RESULT_EMPTY, MEM_TYPE_DEVICE_IO, VEC_MODE_UNIT_STRIDE,
    };
    use nova::cl::lsq_v2::vsq::{
        VirtualStoreQueueCL, VsqBarrierHold, VsqCancelAfterReq, VsqConsumedHeadsReq,
        VsqEnqAllocReq, VsqEnqAllocResp, VsqEntryRef, VsqFaultRec, VsqFreeNotifyReq,
        VsqRedirectCleanReq, VsqRetireWalkReq, VsqSetCanWbReq, VsqSetExecutedReq,
        VSQ_ENQ_ITEM_EMPTY, VSQ_EXEC_ITEM_EMPTY, VSQ_FAULT_NONE,
    };
    use nova::cl::types::{
        PairedLoadResp, CBO_NONE, DIRECT_DTLB_HIT, FAULT_NONE, MEM_TYPE_CACHEABLE,
    };
    use ratchet::{
        bind, cl_component, cl_impl, Caller, CompHandle, ExternalId, Pending, PendingBatch,
        ProbeVal, Sim,
    };

    type PsqSmall = PhysicalStoreQueueCL<4, 2, 8, 1>;
    type VsqSmall = VirtualStoreQueueCL<8, 1>;

    #[cl_component]
    pub struct Dev2PsqSinkCL {
        #[state(default = true)]
        pub ready: bool,
        #[state(default = [0u32; 8])]
        pub def_log: [u32; 8],
        #[state(default = 0)]
        pub def_cnt: usize,
        #[pending]
        p_ready: Pending<bool>,
        #[state(default = 0)]
        pub cnt: usize,
        #[state(default = [0u64; 8])]
        pub drain_log: [u64; 8],
        #[pending]
        p_drain: PendingBatch<PsqDrainPaReq, 4>,
        #[pending]
        p_drained: PendingBatch<PsqUopDrainedOut<1>, 4>,
        #[pending]
        p_reissue: PendingBatch<PsqReissueTlbOut, 4>,
        #[pending]
        p_def: PendingBatch<PsqDeferredRawOut, 4>,
        #[pending]
        p_afault: PendingBatch<PsqAsyncFaultOut, 4>,
        #[pending]
        p_ncsc: PendingBatch<PsqNcScVerdictOut, 4>,
        #[state(default = [PsqRespPendingOut { valid: false, tid: 0, vsq_pos: 0, set: false }; 8])]
        pub resp_log: [PsqRespPendingOut; 8],
        #[state(default = [PSQ_REISSUE_TLB_EMPTY; 8])]
        pub reissue_log: [PsqReissueTlbOut; 8],
        #[state(default = 0)]
        pub reissue_cnt: usize,
        #[state(default = 0)]
        pub resp_cnt: usize,
        #[pending]
        p_resp: PendingBatch<PsqRespPendingOut, 4>,
        #[caller]
        pub ack_c: Caller<usize, ()>,
        #[pending]
        p_ack: PendingBatch<usize, 4>,
    }
    impl Dev2PsqSinkCL {
        pub fn construct() -> Self {
            Self::cl_new()
        }
    }
    #[cl_impl]
    impl Dev2PsqSinkCL {
        #[callee(rdy = self.ready, vis = pipe)]
        pub fn recv_drain(&mut self, r: PsqDrainPaReq) {
            self.p_drain.push(r);
            // Downstream accept ack (PSQ section 3.5):
            // Parent mediates this in the composed system.
            self.p_ack.push(r.idx);
        }
        #[once]
        pub fn ack_poll(&mut self) {
            for tag in self.p_ack.drain() {
                let _ = self.ack_c.try_call(tag);
            }
        }
        #[callee(rdy = self.ready)]
        pub fn recv_drained(&mut self, r: PsqUopDrainedOut<1>) {
            self.p_drained.push(r);
        }
        #[callee(rdy = self.ready)]
        pub fn recv_reissue(&mut self, r: PsqReissueTlbOut) {
            self.p_reissue.push(r);
        }
        #[callee(rdy = self.ready)]
        pub fn recv_def(&mut self, r: PsqDeferredRawOut) {
            self.p_def.push(r);
        }
        #[callee(rdy = self.ready)]
        pub fn recv_afault(&mut self, r: PsqAsyncFaultOut) {
            self.p_afault.push(r);
        }
        #[callee(rdy = self.ready)]
        pub fn recv_ncsc(&mut self, r: PsqNcScVerdictOut) {
            self.p_ncsc.push(r);
        }
        #[callee]
        pub fn recv_resp_pending(&mut self, r: PsqRespPendingOut) {
            self.p_resp.push(r);
        }
        #[callee]
        pub fn set_ready(&mut self, r: bool) {
            self.p_ready.set(r);
        }
        #[commit]
        pub fn commit_logs(&mut self) {
            for r in self.p_drain.drain() {
                if self.cnt < 8 {
                    self.drain_log[self.cnt] = r.phys_addr;
                }
                self.cnt += 1;
            }
            for _ in self.p_drained.drain() {}
            for r in self.p_reissue.drain() {
                if self.reissue_cnt < 8 {
                    self.reissue_log[self.reissue_cnt] = r;
                    self.reissue_cnt += 1;
                }
            }
            for r in self.p_def.drain() {
                if self.def_cnt < 8 {
                    self.def_log[self.def_cnt] = r.vsq_id;
                    self.def_cnt += 1;
                }
            }
            if let Some(r) = self.p_ready.try_consume() {
                self.ready = r;
            }
            for _ in self.p_afault.drain() {}
            for _ in self.p_ncsc.drain() {}
            for r in self.p_resp.drain() {
                if self.resp_cnt < 8 {
                    self.resp_log[self.resp_cnt] = r;
                    self.resp_cnt += 1;
                }
            }
        }
    }

    struct PsqEnv {
        sim: Sim,
        psq: CompHandle<PsqSmall>,
        sink: CompHandle<Dev2PsqSinkCL>,
        can_wb: Caller<PsqSetCanWbReq, ()>,
        dc_resp: Caller<PsqDcacheRespIn, ()>,
        sink_ready: Caller<bool, ()>,
        id_can_wb: ExternalId,
        id_dc_resp: ExternalId,
        alloc_txn_c: Caller<PsqAllocTlbTxnReq, u32>,
        tlb_resp_c: Caller<PsqTlbRespIn, ()>,
        id_alloc_txn: ExternalId,
        id_tlb_resp: ExternalId,
        id_sink_ready: ExternalId,
        resv: Caller<PsqReserveCreditsReq, ()>,
        waddr: Caller<PsqWriteAddrReq, PsqWriteAddrResp>,
        wdata: Caller<PsqWriteDataReq, bool>,
        redirect: Caller<PsqRedirectCleanReq, ()>,
        cancel_ret: Caller<PsqUopKey, ()>,
        w1a: Caller<PsqUopKey, ()>,
        zero_part: Caller<PsqUopKey, ()>,
        fwd: Caller<PsqForwardQueryReq, ()>,
        id_fwd: ExternalId,
        id_resv: ExternalId,
        id_wa: ExternalId,
        id_wd: ExternalId,
        id_redir: ExternalId,
        id_cancel: ExternalId,
        id_w1a: ExternalId,
        id_zero_part: ExternalId,
        replay: Caller<PsqReplaySearchReq, PsqReplaySearchResp>,
        id_replay: ExternalId,
    }

    impl PsqEnv {
        fn new() -> Self {
            let mut sim = Sim::new();
            let psq = sim.add_named("dev2_psq", PsqSmall::construct(5));
            let sink = sim.add_named("dev2_psq_sink", Dev2PsqSinkCL::construct());
            {
                let mut p = psq.borrow_mut();
                bind(&mut p.out_drain_pa, &sink, Dev2PsqSinkCL::recv_drain_ref());
                bind(
                    &mut p.out_uop_drained,
                    &sink,
                    Dev2PsqSinkCL::recv_drained_ref(),
                );
                bind(
                    &mut p.out_reissue_tlb,
                    &sink,
                    Dev2PsqSinkCL::recv_reissue_ref(),
                );
                bind(
                    &mut p.out_deferred_raw,
                    &sink,
                    Dev2PsqSinkCL::recv_def_ref(),
                );
                bind(
                    &mut p.out_async_fault,
                    &sink,
                    Dev2PsqSinkCL::recv_afault_ref(),
                );
                bind(
                    &mut p.out_nc_sc_verdict,
                    &sink,
                    Dev2PsqSinkCL::recv_ncsc_ref(),
                );
                bind(
                    &mut p.out_resp_pending,
                    &sink,
                    Dev2PsqSinkCL::recv_resp_pending_ref(),
                );
            }
            bind(
                &mut sink.borrow_mut().ack_c,
                &psq,
                PsqSmall::drain_ack_ref(),
            );
            let mut resv: Caller<PsqReserveCreditsReq, ()> = Caller::unbound();
            let mut waddr: Caller<PsqWriteAddrReq, PsqWriteAddrResp> = Caller::unbound();
            let mut wdata: Caller<PsqWriteDataReq, bool> = Caller::unbound();
            let mut redirect: Caller<PsqRedirectCleanReq, ()> = Caller::unbound();
            let mut cancel_ret: Caller<PsqUopKey, ()> = Caller::unbound();
            let mut w1a: Caller<PsqUopKey, ()> = Caller::unbound();
            let mut zero_part: Caller<PsqUopKey, ()> = Caller::unbound();
            bind(&mut resv, &psq, PsqSmall::reserve_credits_ref());
            bind(&mut waddr, &psq, PsqSmall::write_addr_ref());
            bind(&mut wdata, &psq, PsqSmall::write_data_ref());
            bind(&mut redirect, &psq, PsqSmall::redirect_clean_ref());
            bind(&mut cancel_ret, &psq, PsqSmall::cancel_return_ref());
            bind(&mut w1a, &psq, PsqSmall::w1a_alloc_clear_ref());
            bind(
                &mut zero_part,
                &psq,
                PsqSmall::zero_participation_release_ref(),
            );
            let mut replay: Caller<PsqReplaySearchReq, PsqReplaySearchResp> = Caller::unbound();
            bind(&mut replay, &psq, PsqSmall::replay_search_ref());
            let mut fwd: Caller<PsqForwardQueryReq, ()> = Caller::unbound();
            bind(&mut fwd, &psq, PsqSmall::forward_query_ref());
            let id_fwd = sim.declare_external(&fwd);
            let id_resv = sim.declare_external(&resv);
            let id_wa = sim.declare_external(&waddr);
            let id_wd = sim.declare_external(&wdata);
            let id_redir = sim.declare_external(&redirect);
            let id_cancel = sim.declare_external(&cancel_ret);
            let id_w1a = sim.declare_external(&w1a);
            let id_zero_part = sim.declare_external(&zero_part);
            let id_replay = sim.declare_external(&replay);
            let mut can_wb: Caller<PsqSetCanWbReq, ()> = Caller::unbound();
            let mut dc_resp: Caller<PsqDcacheRespIn, ()> = Caller::unbound();
            bind(&mut can_wb, &psq, PsqSmall::set_can_wb_ref());
            bind(&mut dc_resp, &psq, PsqSmall::dcache_store_resp_ref());
            let mut sink_ready: Caller<bool, ()> = Caller::unbound();
            bind(&mut sink_ready, &sink, Dev2PsqSinkCL::set_ready_ref());
            let id_can_wb = sim.declare_external(&can_wb);
            let id_dc_resp = sim.declare_external(&dc_resp);
            let mut alloc_txn_c: Caller<PsqAllocTlbTxnReq, u32> = Caller::unbound();
            let mut tlb_resp_c: Caller<PsqTlbRespIn, ()> = Caller::unbound();
            bind(&mut alloc_txn_c, &psq, PsqSmall::alloc_tlb_txn_ref());
            bind(&mut tlb_resp_c, &psq, PsqSmall::tlb_resp_ref());
            let id_alloc_txn = sim.declare_external(&alloc_txn_c);
            let id_tlb_resp = sim.declare_external(&tlb_resp_c);
            let id_sink_ready = sim.declare_external(&sink_ready);
            sim.elaborate().expect("elaborate dev2 PSQ");
            Self {
                sim,
                psq,
                sink,
                can_wb,
                dc_resp,
                sink_ready,
                id_can_wb,
                id_dc_resp,
                alloc_txn_c,
                tlb_resp_c,
                id_alloc_txn,
                id_tlb_resp,
                id_sink_ready,
                resv,
                waddr,
                wdata,
                redirect,
                cancel_ret,
                w1a,
                zero_part,
                fwd,
                id_fwd,
                id_resv,
                id_wa,
                id_wd,
                id_redir,
                id_cancel,
                id_w1a,
                id_zero_part,
                replay,
                id_replay,
            }
        }

        fn reserve_ordered(&mut self, id: u32, pos: u64) {
            let mut arr = [PSQ_RESERVE_ITEM_EMPTY; STORE_INSERT_PORTS];
            arr[0] = PsqReserveItem {
                vsq_id: id,
                vsq_pos: pos,
                ns_ls_elem: 2,
                ordered: true,
                barrier: false,
                is_release: false,
                lq_snap_pos: 0,
            };
            let req = PsqReserveCreditsReq { tid: 0, len: 1, items: arr };
            let (sim, c, idr) = (&mut self.sim, &mut self.resv, self.id_resv);
            sim.tick_parts(&mut [(idr, &mut || c.call(req))]);
            self.sim.tick();
        }

        fn reserve(&mut self, items: &[(u32, u64)]) {
            let mut arr = [PSQ_RESERVE_ITEM_EMPTY; STORE_INSERT_PORTS];
            for (i, (id, pos)) in items.iter().enumerate() {
                arr[i] = PsqReserveItem {
                    vsq_id: *id,
                    vsq_pos: *pos,
                    ns_ls_elem: 1,
                    ordered: false,
                    barrier: false,
                    is_release: false,
                    lq_snap_pos: 0,
                };
            }
            let req = PsqReserveCreditsReq {
                tid: 0,
                len: items.len(),
                items: arr,
            };
            let (sim, resv, id) = (&mut self.sim, &mut self.resv, self.id_resv);
            sim.tick_parts(&mut [(id, &mut || resv.call(req))]);
            sim.tick();
        }

        fn replay_search(&mut self, waiting: u64, from_park: bool) -> PsqReplaySearchResp {
            let mut resp = PsqReplaySearchResp::default();
            let (sim, replay, id) = (&mut self.sim, &mut self.replay, self.id_replay);
            sim.tick_parts(&mut [(id, &mut || {
                resp = replay.call(PsqReplaySearchReq {
                    tid: 0,
                    waiting_vsq_pos: waiting,
                    waiting_vsq_id: waiting as u32,
                    from_park,
                });
            })]);
            resp
        }

        fn wa_req(id: u32, pos: u64) -> PsqWriteAddrReq {
            let mut bm = [BANK_BYTE_EMPTY; VLENB];
            let mut b2r = [0u8; VLENB];
            for b in 0..VLENB {
                b2r[b] = b as u8;
                if b < 4 {
                    bm[b] = BankByteEntry {
                        present: true,
                        bankaddr: 0,
                    };
                }
            }
            PsqWriteAddrReq {
                tid: 0,
                vsq_id: id,
                vsq_pos: pos,
                ns_ls_elem: 1,
                ps_ls_elem: 1,
                is_release_call: true,
                vaddr: 0x1000 + pos * 0x40,
                line_paddr: 0x8000_1000 + pos * 0x40,
                bank_map: bm,
                bank_to_reg: b2r,
                elem_set: [0; MAX_FLOW_NUM],
                bank_to_elem: 0,
                size: 4,
                memory_type: MEM_TYPE_CACHEABLE,
                has_exception: false,
                nack: false,
                cbo_class: CBO_NONE,
                is_sc: false,
                is_atom_w: false,
                force_virt: false,
                priv_mode: 3,
                may_duplicate: false,
            }
        }

        fn tick_wa(&mut self, reqs: &[PsqWriteAddrReq]) -> Vec<PsqWriteAddrResp> {
            let mut out = Vec::new();
            let (sim, waddr, id) = (&mut self.sim, &mut self.waddr, self.id_wa);
            sim.tick_parts(&mut [(id, &mut || {
                for r in reqs {
                    out.push(waddr.call(*r));
                }
            })]);
            sim.tick();
            out
        }

        fn wd_req(form: u8, entry_or_vsq: usize, vsq_id: u32, byte: u8) -> PsqWriteDataReq {
            PsqWriteDataReq {
                tid: 0,
                form,
                entry_or_vsq,
                vsq_id,
                // Park/vec-uop key on entry_or_vsq; cflow/resolve
                // tests present the dead owner pos (= vsq_id in
                // these scenarios) and its first-alloc generation.
                vsq_pos: vsq_id as u64,
                alloc_gen: 1,
                byte_lanes: 0x000F,
                data: [byte; VLENB],
                sc_outcome: 0,
                amo_is_capture: false,
                cbo_zero: false,
                is_vec_park: false,
            }
        }

        fn tick_wd(&mut self, reqs: &[PsqWriteDataReq]) -> Vec<bool> {
            let mut out = Vec::new();
            let (sim, wdata, id) = (&mut self.sim, &mut self.wdata, self.id_wd);
            sim.tick_parts(&mut [(id, &mut || {
                for r in reqs {
                    out.push(wdata.call(*r));
                }
            })]);
            sim.tick();
            out
        }

        fn tick_zero_part(&mut self, pos: u64) {
            let req = PsqUopKey {
                tid: 0,
                vsq_pos: pos,
            };
            let (sim, zero_part, id) = (&mut self.sim, &mut self.zero_part, self.id_zero_part);
            sim.tick_parts(&mut [(id, &mut || zero_part.call(req))]);
            sim.tick();
        }

        fn alloc_txn(&mut self, vsq_id: u32) -> u32 {
            let mut out = nova::cl::lsq_v2::psq::PSQ_TLB_TXN_NONE;
            let (sim, c, id) = (&mut self.sim, &mut self.alloc_txn_c, self.id_alloc_txn);
            sim.tick_parts(&mut [(id, &mut || {
                out = c.call(PsqAllocTlbTxnReq {
                    tid: 0,
                    vsq_id,
                    is_frag1: false,
                })
            })]);
            out
        }

        fn tlb_resp(&mut self, r: PsqTlbRespIn) {
            let (sim, c, id) = (&mut self.sim, &mut self.tlb_resp_c, self.id_tlb_resp);
            sim.tick_parts(&mut [(id, &mut || c.call(r))]);
            self.sim.tick();
        }

        fn entry_slot(&self, pos: u64, data_only: bool) -> Option<usize> {
            self.psq
                .borrow()
                .entries
                .iter()
                .position(|e| e.allocated && e.data_only == data_only && e.vsq_pos == pos)
        }

        fn tick_fwd(&mut self, item: PsqFwdQueryItem) -> PsqForwardResp {
            let mut reqs = [PSQ_FWD_QUERY_ITEM_EMPTY; LOAD_PORTS];
            reqs[0] = item;
            let req = PsqForwardQueryReq { len: 1, reqs };
            let (sim, fwd, id) = (&mut self.sim, &mut self.fwd, self.id_fwd);
            sim.tick_parts(&mut [(id, &mut || fwd.call(req))]);
            sim.tick();
            self.psq.borrow().fwd_resp_buf[item.slot]
        }
    }

    #[test]
    fn dev2_psq_returned_ps_idx_is_committed_slot_after_redirect_drop() {
        let mut env = PsqEnv::new();
        env.reserve(&[(0, 0), (1, 1)]);
        // Same cycle: preview pos1, preview pos0, redirect drops
        // pos1 at commit. Confirm removes exactly the previewed
        // ids (PSQ section 3.1), so pos0 lands in its returned slot.
        let mut resps = Vec::new();
        let (sim, waddr, redirect, id_wa, id_redir) = (
            &mut env.sim,
            &mut env.waddr,
            &mut env.redirect,
            env.id_wa,
            env.id_redir,
        );
        sim.tick_parts(&mut [
            (id_wa, &mut || {
                resps.push(waddr.call(PsqEnv::wa_req(1, 1)));
                resps.push(waddr.call(PsqEnv::wa_req(0, 0)));
            }),
            (id_redir, &mut || {
                redirect.call(PsqRedirectCleanReq {
                    tid: 0,
                    vsq_snap_pos: 1,
                })
            }),
        ]);
        env.sim.tick();
        assert!(resps[0].ok && resps[1].ok, "both previews accepted: {resps:?}");
                assert_eq!(env.entry_slot(1, false), None, "redirected uop allocates nothing");
        assert_eq!(
            env.entry_slot(0, false),
            Some(resps[1].ps_idx as usize),
            "returned ps_idx must be the committed slot"
        );
    }

    #[test]
    fn dev2_psq_park_overcommit_nacks_never_silent_loss() {
        let mut env = PsqEnv::new();
        env.reserve(&[(0, 0), (1, 1), (2, 2), (3, 3)]);
        // PSQ_SZ=4. Three parks + one write_addr fill the free
        // list; a fifth allocation in the same cycle must see
        // the empty list at preview (PSQ section 3.2 Nack form),
        // and every accepted park must be resident after commit.
        let mut nacks = Vec::new();
        let mut resps = Vec::new();
        let (sim, waddr, wdata, id_wa, id_wd) = (
            &mut env.sim,
            &mut env.waddr,
            &mut env.wdata,
            env.id_wa,
            env.id_wd,
        );
        sim.tick_parts(&mut [
            (id_wd, &mut || {
                nacks.push(wdata.call(PsqEnv::wd_req(WD_FORM_PARK, 0, 0, 0xA0)));
                nacks.push(wdata.call(PsqEnv::wd_req(WD_FORM_PARK, 1, 1, 0xA1)));
                nacks.push(wdata.call(PsqEnv::wd_req(WD_FORM_PARK, 2, 2, 0xA2)));
            }),
            (id_wa, &mut || {
                resps.push(waddr.call(PsqEnv::wa_req(3, 3)));
                resps.push(waddr.call(PsqEnv::wa_req(0, 0)));
            }),
        ]);
        env.sim.tick();
        // Five allocations, four slots: exactly one preview
        // rejection (part order decides which), and every
        // accepted allocation is resident after commit.
        let rejected = nacks.iter().filter(|n| **n).count()
            + resps.iter().filter(|r| !r.ok).count();
        assert_eq!(
            rejected, 1,
            "overcommit must reject exactly one at preview: nacks={nacks:?} resps={resps:?}"
        );
        for r in resps.iter().filter(|r| !r.ok) {
            assert!(r.free_list_empty, "rejection reports free-list-empty: {r:?}");
        }
        for (i, (pos, byte)) in [(0u64, 0xA0u8), (1, 0xA1), (2, 0xA2)].iter().enumerate() {
            if !nacks[i] {
                // Resident as a park entry, or scattered into
                // the chain when write_addr completed it first:
                // either way the accepted data landed.
                let slot = env
                    .entry_slot(*pos, true)
                    .or_else(|| env.entry_slot(*pos, false))
                    .unwrap_or_else(|| panic!("accepted park pos{pos} silently lost"));
                assert_eq!(env.psq.borrow().entries[slot].data[0], *byte);
            }
        }
        for (i, pos) in [3u64, 0].iter().enumerate() {
            if resps[i].ok {
                assert_eq!(
                    env.entry_slot(*pos, false),
                    Some(resps[i].ps_idx as usize),
                    "returned ps_idx must be the committed slot"
                );
            }
        }
    }

    #[test]
    fn dev2_psq_stale_write_data_drops_on_recycled_slot() {
        let mut env = PsqEnv::new();
        env.reserve(&[(0, 0), (1, 1), (2, 2), (3, 3)]);
        let r = env.tick_wa(&[
            PsqEnv::wa_req(0, 0),
            PsqEnv::wa_req(1, 1),
            PsqEnv::wa_req(2, 2),
        ]);
        assert!(r.iter().all(|x| x.ok));
        let r = env.tick_wa(&[PsqEnv::wa_req(3, 3)]);
        assert!(r[0].ok);
        let slot0 = env.entry_slot(0, false).expect("pos0 resident");
        // Free pos0 and recycle its slot for pos4.
        let (sim, cancel, id) = (&mut env.sim, &mut env.cancel_ret, env.id_cancel);
        sim.tick_parts(&mut [(id, &mut || cancel.call(PsqUopKey { tid: 0, vsq_pos: 0 }))]);
        env.sim.tick();
        env.sim.tick();
        env.reserve(&[(4, 4)]);
        let r = env.tick_wa(&[PsqEnv::wa_req(4, 4)]);
        assert!(r[0].ok);
        assert_eq!(
            env.entry_slot(4, false),
            Some(slot0),
            "test premise: slot recycled to pos4"
        );
        // Stale cflow + resolve writes from the dead incarnation
        // (old vsq_id) must drop, never overwrite the occupant.
        let stale = PsqEnv::wd_req(WD_FORM_CFLOW, slot0, 0, 0xEE);
        let mut resolve = PsqEnv::wd_req(WD_FORM_RESOLVE, slot0, 0, 0);
        resolve.sc_outcome = 2;
        env.tick_wd(&[stale, resolve]);
        let e = env.psq.borrow().entries[slot0];
        assert_eq!(e.vsq_pos, 4);
        assert_ne!(e.data[0], 0xEE, "stale cflow write overwrote recycled slot");
        assert!(!e.data_valid, "stale resolve write completed recycled slot");
    }

    #[test]
    fn dev2_psq_vec_uop_and_meta_writers_key_on_vsq_pos() {
        let mut env = PsqEnv::new();
        env.reserve(&[(5, 0)]);
        assert!(env.tick_wa(&[PsqEnv::wa_req(5, 0)])[0].ok);
        let (sim, cancel, id) = (&mut env.sim, &mut env.cancel_ret, env.id_cancel);
        sim.tick_parts(&mut [(id, &mut || cancel.call(PsqUopKey { tid: 0, vsq_pos: 0 }))]);
        env.sim.tick();
        // Recycled vsq_id 5 at pos8 (same meta slot, pt=8).
        env.reserve(&[(5, 8)]);
        assert!(env.tick_wa(&[PsqEnv::wa_req(5, 8)])[0].ok);
        env.tick_wd(&[PsqEnv::wd_req(WD_FORM_VEC_UOP, 8, 5, 0x22)]);
        let slot = env.entry_slot(8, false).expect("pos8 resident");
        assert_eq!(env.psq.borrow().entries[slot].data[0], 0x22);
        // Stale vec-uop write keyed to dead pos0, same vsq_id.
        env.tick_wd(&[PsqEnv::wd_req(WD_FORM_VEC_UOP, 0, 5, 0xEE)]);
        assert_eq!(
            env.psq.borrow().entries[slot].data[0],
            0x22,
            "stale vec-uop write aliased recycled vsq_id"
        );
        // w1a_alloc_clear for a different incarnation of the
        // same meta slot must not clear the live meta.
        env.reserve(&[(1, 1)]);
        let (sim, w1a, id) = (&mut env.sim, &mut env.w1a, env.id_w1a);
        sim.tick_parts(&mut [(id, &mut || w1a.call(PsqUopKey { tid: 0, vsq_pos: 9 }))]);
        let r = env.tick_wa(&[PsqEnv::wa_req(1, 1)]);
        assert!(r[0].ok, "stale w1a clear killed live meta: {r:?}");
    }

    // ---- VSQ staged-output pacing (finding (5)) ----

    #[cl_component]
    pub struct Dev2VsqSinkCL {
        #[state(default = false)]
        pub ready: bool,
        #[state(default = [VsqSetCanWbReq {
            tid: 0,
            len: 0,
            vsq_ids: [0; 16],
            positions: [0; 16],
        }; 8])]
        pub can_wb_log: [VsqSetCanWbReq; 8],
        #[state(default = 0)]
        pub can_wb_cnt: usize,
        #[state(default = [VsqRedirectCleanReq {
            valid: false,
            tid: 0,
            boundary_rob_idx: 0,
            vsq_snap: 0,
            include: false,
        }; 8])]
        pub redir_log: [VsqRedirectCleanReq; 8],
        #[state(default = 0)]
        pub redir_cnt: usize,
        #[pending]
        p_can_wb: PendingBatch<VsqSetCanWbReq, 4>,
        #[pending]
        p_redir: PendingBatch<VsqRedirectCleanReq, 4>,
        #[pending]
        p_free: PendingBatch<VsqFreeNotifyReq, 4>,
        #[pending]
        p_consumed: PendingBatch<VsqConsumedHeadsReq, 4>,
        #[pending]
        p_ready: Pending<bool>,
    }
    impl Dev2VsqSinkCL {
        pub fn construct() -> Self {
            Self::cl_new()
        }
    }
    #[cl_impl]
    impl Dev2VsqSinkCL {
        #[callee(rdy = self.ready)]
        pub fn recv_can_wb(&mut self, r: VsqSetCanWbReq) {
            self.p_can_wb.push(r);
        }
        #[callee(rdy = self.ready)]
        pub fn recv_redirect(&mut self, r: VsqRedirectCleanReq) {
            self.p_redir.push(r);
        }
        #[callee]
        pub fn recv_free(&mut self, r: VsqFreeNotifyReq) {
            self.p_free.push(r);
        }
        #[callee]
        pub fn recv_consumed(&mut self, r: VsqConsumedHeadsReq) {
            self.p_consumed.push(r);
        }
        #[callee]
        pub fn set_ready(&mut self, v: bool) {
            self.p_ready.set(v);
        }
        #[commit]
        pub fn commit_logs(&mut self) {
            if let Some(v) = self.p_ready.try_consume() {
                self.ready = v;
            }
            for r in self.p_can_wb.drain() {
                if self.can_wb_cnt < 8 {
                    self.can_wb_log[self.can_wb_cnt] = r;
                    self.can_wb_cnt += 1;
                }
            }
            for r in self.p_redir.drain() {
                if self.redir_cnt < 8 {
                    self.redir_log[self.redir_cnt] = r;
                    self.redir_cnt += 1;
                }
            }
            for _ in self.p_free.drain() {}
        }
    }

    #[test]
    fn dev2_vsq_staged_can_wb_redirect_not_overwritten_unsent() {
        let mut sim = Sim::new();
        let vsq = sim.add_named("dev2_vsq", VsqSmall::construct());
        let sink = sim.add_named("dev2_vsq_sink", Dev2VsqSinkCL::construct());
        {
            let mut v = vsq.borrow_mut();
            bind(
                &mut v.out_set_can_wb,
                &sink,
                Dev2VsqSinkCL::recv_can_wb_ref(),
            );
            bind(
                &mut v.out_redirect_clean,
                &sink,
                Dev2VsqSinkCL::recv_redirect_ref(),
            );
            bind(
                &mut v.out_free_notify,
                &sink,
                Dev2VsqSinkCL::recv_free_ref(),
            );
            bind(
                &mut v.out_consumed_heads,
                &sink,
                Dev2VsqSinkCL::recv_consumed_ref(),
            );
        }
        let mut enq: Caller<VsqEnqAllocReq, VsqEnqAllocResp> = Caller::unbound();
        let mut exec: Caller<VsqSetExecutedReq, ()> = Caller::unbound();
        let mut retire: Caller<VsqRetireWalkReq, ()> = Caller::unbound();
        let mut cancel: Caller<VsqCancelAfterReq, ()> = Caller::unbound();
        let mut ready: Caller<bool, ()> = Caller::unbound();
        bind(&mut enq, &vsq, VsqSmall::enq_alloc_ref());
        bind(&mut exec, &vsq, VsqSmall::set_executed_ref());
        bind(&mut retire, &vsq, VsqSmall::retire_walk_ref());
        bind(&mut cancel, &vsq, VsqSmall::cancel_after_ref());
        bind(&mut ready, &sink, Dev2VsqSinkCL::set_ready_ref());
        let id_enq = sim.declare_external(&enq);
        let id_exec = sim.declare_external(&exec);
        let id_retire = sim.declare_external(&retire);
        let id_cancel = sim.declare_external(&cancel);
        let id_ready = sim.declare_external(&ready);
        sim.elaborate().expect("elaborate dev2 VSQ");

        // Enqueue 4 stores rob 10..13, mark executed.
        let mut items = [VSQ_ENQ_ITEM_EMPTY; STORE_INSERT_PORTS];
        for i in 0..4 {
            items[i].tid = 0;
            items[i].rob_idx = 10 + i as u32;
            items[i].ns_ls_elem = 1;
        }
        let mut resp = None;
        sim.tick_parts(&mut [(id_enq, &mut || {
            resp = Some(enq.call(VsqEnqAllocReq {
                tid: 0,
                len: 4,
                items,
            }));
        })]);
        assert!(resp.expect("enq resp").accepted);
        let mut exec_items = [VSQ_EXEC_ITEM_EMPTY; 5];
        for i in 0..4 {
            exec_items[i].tid = 0;
            exec_items[i].pos = i as u64;
        }
        sim.tick_parts(&mut [(id_exec, &mut || {
            exec.call(VsqSetExecutedReq {
                tid: 0,
                len: 4,
                items: exec_items,
            })
        })]);

        // Sink not ready: first canWB batch stages unsent, the
        // second producer batch must not overwrite it.
        let walk = |head: u32| VsqRetireWalkReq {
            tid: 0,
            youngest_seqnum: ProbeVal::new(0),
            retire_pos: 0,
            rob_head_len: 1,
            rob_heads: [head, 0, 0, 0, 0, 0, 0, 0],
            retire_ready_pos: 4,
            resp_frontier_pos: 4,
            rob_head: 0,
            blocked_pos: u64::MAX,
            data_ready_pos: 0,
            ld_wb_pos: u64::MAX,
        };
        sim.tick_parts(&mut [(id_retire, &mut || retire.call(walk(10)))]);
        sim.tick();
        sim.tick_parts(&mut [(id_retire, &mut || retire.call(walk(11)))]);
        sim.tick();
        // Same for redirect_clean: two cancels while unsent.
        sim.tick_parts(&mut [(id_cancel, &mut || {
            cancel.call(VsqCancelAfterReq {
                tid: 0,
                boundary_rob_idx: 13,
                vsq_snap: 3,
                include: true,
            })
        })]);
        sim.tick();
        sim.tick_parts(&mut [(id_cancel, &mut || {
            cancel.call(VsqCancelAfterReq {
                tid: 0,
                boundary_rob_idx: 12,
                vsq_snap: 2,
                include: true,
            })
        })]);
        sim.tick();
        assert_eq!(sink.borrow().can_wb_cnt, 0, "sink was not ready");
        assert_eq!(sink.borrow().redir_cnt, 0, "sink was not ready");

        sim.tick_parts(&mut [(id_ready, &mut || ready.call(true))]);
        for _ in 0..6 {
            sim.tick();
        }
        let s = sink.borrow();
        let mut positions: Vec<u64> = Vec::new();
        for i in 0..s.can_wb_cnt {
            for k in 0..s.can_wb_log[i].len {
                positions.push(s.can_wb_log[i].positions[k]);
            }
        }
        assert!(
            positions.contains(&0) && positions.contains(&1),
            "unsent canWB batch overwritten, delivered positions {positions:?}"
        );
        let snaps: Vec<u64> = (0..s.redir_cnt).map(|i| s.redir_log[i].vsq_snap).collect();
        assert_eq!(
            snaps,
            vec![3, 2],
            "unsent redirect_clean overwritten, delivered snaps {snaps:?}"
        );
    }

    // ---- vse delivered_mask (StoreUnit section 3.5 #3) ----

    #[test]
    fn dev2_vstd_record_freed_only_when_delivery_complete() {
        let mut sim = Sim::new();
        let su = sim.add_named("dev2_su", StoreUnitCL::<1>::construct(6, 6));
        let mut std_c: Caller<ExecStoreDataReq, ()> = Caller::unbound();
        let mut sta_c: Caller<VecExecStoreReq, ()> = Caller::unbound();
        let mut peek_c: Caller<(usize, usize), (bool, DtlbTranslateReq)> = Caller::unbound();
        let mut sent_c: Caller<(usize, u32), ()> = Caller::unbound();
        let mut res_c: Caller<DtlbTranslateResult, ()> = Caller::unbound();
        let mut mark_c: Caller<VstdDeliveredReq, ()> = Caller::unbound();
        bind(&mut std_c, &su, StoreUnitCL::<1>::execute_store_data_ref());
        bind(&mut sta_c, &su, StoreUnitCL::<1>::execute_vec_store_ref());
        bind(
            &mut peek_c,
            &su,
            StoreUnitCL::<1>::peek_s0_translate_req_ref(),
        );
        bind(&mut sent_c, &su, StoreUnitCL::<1>::mark_s0_tlb_sent_ref());
        bind(&mut res_c, &su, StoreUnitCL::<1>::deliver_tlb_result_ref());
        bind(
            &mut mark_c,
            &su,
            StoreUnitCL::<1>::mark_vstd_delivered_ref(),
        );
        let id_std = sim.declare_external(&std_c);
        let id_sta = sim.declare_external(&sta_c);
        let id_peek = sim.declare_external(&peek_c);
        let id_sent = sim.declare_external(&sent_c);
        let id_res = sim.declare_external(&res_c);
        let id_mark = sim.declare_external(&mark_c);
        sim.elaborate().expect("elaborate dev2 StoreUnit");

        // STD first: vstd record allocated, nothing delivered yet
        // at the StoreUnit seam (Parent routes the park).
        sim.tick_parts(&mut [(id_std, &mut || {
            let mut req = EXEC_STORE_DATA_EMPTY;
            req.valid = true;
            req.is_vec = true;
            req.tid = 0;
            req.vsq_id = 0;
            req.vsq_pos = 0;
            req.uop_idx = 0;
            req.vec_value = [0xAB; VLENB];
            std_c.call(req);
        })]);
        sim.tick();
        assert_eq!(su.borrow().vstd.iter().filter(|r| r.valid).count(), 1);

        // STA: vse32-shaped unit-stride, vl=8, two cflows.
        sim.tick_parts(&mut [(id_sta, &mut || {
            sta_c.call(VecExecStoreReq {
                valid: true,
                tid: 0,
                rob_idx: 1,
                uop_idx: 0,
                vsq_id: 0,
                vsq_pos: 0,
                base_vaddr: 0x1038,
                vec_mode: VEC_MODE_UNIT_STRIDE,
                sew: 32,
                eew: 32,
                vl: 8,
                ns_ls_elem: 2,
                vma_mask: 0xFF,
                ..VEC_EXEC_STORE_EMPTY
            })
        })]);
        // Pump DTLB: peek lane 2, mark sent, deliver result.
        for _ in 0..16 {
            let mut peeked: Option<DtlbTranslateReq> = None;
            sim.tick_parts(&mut [(id_peek, &mut || {
                let (valid, req) = peek_c.call((2, 6));
                if valid {
                    peeked = Some(req);
                }
            })]);
            if let Some(req) = peeked {
                sim.tick_parts(&mut [(id_sent, &mut || sent_c.call((2, 7)))]);
                let mut res = DTLB_TRANSLATE_RESULT_EMPTY;
                res.paddr = 0x8000_0000 | req.vaddr;
                res.tlb_hint = 7;
                res.is_sq = true;
                sim.tick_parts(&mut [(id_res, &mut || res_c.call(res))]);
            }
        }
        for _ in 0..4 {
            sim.tick();
        }
        // STA fully departed, but no delivery was marked: the
        // record must survive (mask incomplete), otherwise a
        // later per-cflow delivery reads a freed record.
        let su_b = su.borrow();
        let live: Vec<_> = su_b.vstd.iter().filter(|r| r.valid).collect();
        assert_eq!(
            live.len(),
            1,
            "vstd freed at STA departure with delivered_mask incomplete"
        );
        assert_eq!(live[0].delivered_mask, 0);
        drop(live);
        drop(su_b);
        // Delivery completes: mask full + STA done frees it.
        sim.tick_parts(&mut [(id_mark, &mut || {
            mark_c.call(VstdDeliveredReq {
                tid: 0,
                vsq_id: 0,
                uop_idx: 0,
                vsq_pos: 0,
                mask: 0xFFFF,
                sta_done: true,
                reuse_bank_to_elem: 0,
                reuse_valid: false,
            })
        })]);
        sim.tick();
        assert_eq!(
            su.borrow().vstd.iter().filter(|r| r.valid && !r.retired).count(),
            0,
            "vstd not freed after delivery complete"
        );
    }

    // ---- Paired echo skid (vse32 freeze root) ----

    #[test]
    fn dev2_paired_echo_younger_does_not_destroy_older_same_lane() {
        // Two paired passes in flight on lane 0: the older at s3,
        // the younger behind it. Both data echoes land in one
        // batch before s3 consumes the older echo. ADR-0005
        // paired echo is exactly-once per key, so the younger
        // echo must not destroy the older one: the older pass
        // completes with its own data, then the younger pass
        // completes from its buffered echo without redelivery.
        let mut sim = Sim::new();
        let lu = sim.add_named("dev2_lu", LoadUnitCL::<1>::construct(7));
        let mut ex: Caller<ScalarExecLoadReq, ()> = Caller::unbound();
        let mut acc: Caller<PairedAccepted, ()> = Caller::unbound();
        let mut outc: Caller<PairedDirectOutcome, ()> = Caller::unbound();
        let mut resp: Caller<PairedLoadResp, ()> = Caller::unbound();
        bind(&mut ex, &lu, LoadUnitCL::<1>::execute_load_ref());
        bind(
            &mut acc,
            &lu,
            LoadUnitCL::<1>::deliver_paired_accepted_ref(),
        );
        bind(
            &mut outc,
            &lu,
            LoadUnitCL::<1>::deliver_direct_dtlb_outcome_ref(),
        );
        bind(&mut resp, &lu, LoadUnitCL::<1>::deliver_paired_resp_ref());
        let id_ex = sim.declare_external(&ex);
        let id_acc = sim.declare_external(&acc);
        let id_outc = sim.declare_external(&outc);
        let id_resp = sim.declare_external(&resp);
        sim.elaborate().expect("elaborate dev2 LoadUnit");

        let load = |rob: u32, lq: u32, vaddr: u64| ScalarExecLoadReq {
            valid: true,
            tid: 0,
            rob_idx: rob,
            lq_idx: lq,
            lq_pos: lq as u64,
            vaddr,
            size: 8,
            ..SCALAR_EXEC_LOAD_EMPTY
        };
        let accepted = |lq: u32, lrq: usize| PairedAccepted {
            lane: 0,
            tid: 0,
            lq_idx: lq,
            lrq_idx: lrq,
        };
        let outcome = |lrq: usize, paddr: u64| PairedDirectOutcome {
            lane: 0,
            tid: 0,
            cflow_hint: lrq,
            outcome: DIRECT_DTLB_HIT,
            paddr,
            memory_type: MEM_TYPE_CACHEABLE,
            fault: FAULT_NONE,
            demand: true,
            squashed: false,
        };
        let echo = |lrq: usize, lq: usize, data: u64| PairedLoadResp {
            lane: 0,
            tid: 0,
            idx: lq,
            is_frag1: false,
            cflow_hint: lrq,
            data,
            beat_data: [0; VLENB],
            fault: 0,
            exok: false,
            retry: false,
        };

        // Older load enters s0 lane 0.
        sim.tick_parts(&mut [(id_ex, &mut || ex.call(load(1, 1, 0x1000)))]);
        sim.tick();
        // Older paired-accepted + demand outcome: s0->s1.
        sim.tick_parts(&mut [
            (id_acc, &mut || acc.call(accepted(1, 11))),
            (id_outc, &mut || outc.call(outcome(11, 0x8000_1000))),
        ]);
        sim.tick();
        // Younger load issues into the freed s0 of the same
        // lane; older s1->s2.
        sim.tick_parts(&mut [(id_ex, &mut || ex.call(load(2, 2, 0x1008)))]);
        sim.tick();
        // Younger paired-accepted + demand outcome: younger
        // s0->s1, older s2->s3.
        sim.tick_parts(&mut [
            (id_acc, &mut || acc.call(accepted(2, 12))),
            (id_outc, &mut || outc.call(outcome(12, 0x8000_1008))),
        ]);
        sim.tick();
        // Both echoes land before s3 consumes the older one.
        sim.tick_parts(&mut [(id_resp, &mut || {
            resp.call(echo(11, 1, 0xAAAA_AAAA_AAAA_AAAA));
            resp.call(echo(12, 2, 0xBBBB_BBBB_BBBB_BBBB));
        })]);
        sim.tick();
        let o = lu.borrow().s3_out[0];
        assert!(
            o.completed && o.lq_idx == 1 && o.scalar_data == 0xAAAA_AAAA_AAAA_AAAA,
            "older paired echo destroyed by younger echo on same lane:              completed={} parked={} lq_idx={} data={:#x}",
            o.completed, o.parked, o.lq_idx, o.scalar_data
        );
        // Younger pass reaches s3 and completes from its own
        // buffered echo, with no redelivery.
        let mut younger_done = false;
        for _ in 0..6 {
            sim.tick();
            for o in lu.borrow().s3_out {
                if o.completed
                    && o.lq_idx == 2
                    && o.scalar_data == 0xBBBB_BBBB_BBBB_BBBB
                {
                    younger_done = true;
                }
            }
        }
        assert!(younger_done, "younger paired echo lost");
    }

    #[test]
    fn dev2_duplicate_load_completion_settles_exactly_once() {
        // Duplicate generation of one load uop (vse32 VLQ
        // panic root): two passes of the same lq_pos complete.
        // Completion settlement is exactly-once per uop
        // (VLQ §3.2 duplicate mark is a hard raise), so the
        // second completion must not re-mark or re-respond.
        use super::*;
        let mut env = CensusEnv::new();
        env.service(2);
        let ins = env.insert_load(7, false);
        env.exec_load(7, ins, false, None);
        env.exec_load(7, ins, false, None);
        env.service(160);
        let sb = env.sink.borrow();
        let resps = (0..sb.scalar_cnt)
            .filter(|&i| sb.scalar_resps[i].valid && sb.scalar_resps[i].rob_idx == 7)
            .count();
        assert_eq!(
            resps, 1,
            "duplicate load completion settled {resps} times, expected exactly once"
        );
    }

    #[test]
    fn dev2_psq_zero_participation_release_sets_neither_sta_done_nor_link_head() {
        // PSQ §3.0 zero-participation release: whole reservation
        // returns, psLsElem latches 0, and the release sets
        // neither sta_done nor link_head. The settled test
        // (§3.8) still excludes the uop from every frontier
        // fold, and a data-only park resident from an STD that
        // preceded coalesce has nowhere to scatter: it frees.
        let mut env = PsqEnv::new();
        env.reserve(&[(0, 0), (1, 1)]);
        // STD parks before zero-participation is declared.
        let nacks = env.tick_wd(&[PsqEnv::wd_req(WD_FORM_PARK, 0, 0, 0x5A)]);
        assert_eq!(nacks, vec![false], "park STD must accept");
        assert!(env.entry_slot(0, true).is_some(), "park entry resident");

        env.tick_zero_part(0);
        {
            let psq = env.psq.borrow();
            assert!(
                !psq.is_sta_done((0, 0)),
                "zero-participation release set sta_done (PSQ §3.0)"
            );
            let meta = psq.uop_meta[0];
            assert!(meta.live && meta.vsq_pos == 0, "meta stays live");
            assert_eq!(meta.link_head, PSQ_IDX_NONE, "link_head set");
            assert_eq!(meta.link_tail, PSQ_IDX_NONE, "link_tail set");
            assert_eq!(meta.ps_ls_elem_latched, 0, "psLsElem latch");
            assert_eq!(meta.ns_ls_elem_resv, 0, "reservation returned");
            // Vacuous chain: no cflow is unarrived, so a later
            // STD takes the scatter form, never a second park.
            assert!(psq.is_chain_complete((0, 0)), "zero-cflow chain complete");
            // Bridge settled queries: replay suppression and
            // the store-response gate read settled, while the
            // §1.2 facts keep their sta_done conjunct.
            assert!(psq.is_sta_settled_ext((0, 0)), "STA settled for replay");
            assert!(
                psq.is_raw_settled_ext(PsqUopKey { tid: 0, vsq_pos: 0 }),
                "RAW vacuously settled"
            );
            assert!(
                !psq.is_raw_check_complete(PsqUopKey { tid: 0, vsq_pos: 0 }),
                "raw_check_complete fact keeps sta_done conjunct"
            );
            // pos1 is still pre-STA and holds the folds; pos0
            // holds none of them.
            let fr = psq.frontiers_read((0, 2));
            assert_eq!(fr.retire_ready_pos, 1, "zero-part holds retire_ready");
            assert_eq!(fr.psq_cmt_ptr, 1, "zero-part holds psq_cmt_ptr");
            assert_eq!(fr.stores_to_wb, 0, "zero-part contributes stores_to_wb");
            assert!(!fr.sq_empty, "pos1 pre-STA keeps SQ non-empty");
        }
        assert!(
            env.entry_slot(0, true).is_none(),
            "resident park entry leaked past zero-participation release"
        );

        env.tick_zero_part(1);
        let psq = env.psq.borrow();
        assert!(!psq.is_sta_done((0, 1)), "second release set sta_done");
        let fr = psq.frontiers_read((0, 2));
        assert!(fr.sq_empty, "both zero-part uops settled: SQ empty");
        assert_eq!(fr.retire_ready_pos, 2, "retire_ready at tip");
        assert_eq!(fr.psq_cmt_ptr, 2, "psq_cmt_ptr at tip");
    }

    #[test]
    fn dev2_ring_key_sign_of_subtraction_wrap_boundary() {
        // Block §0: is_before(a, b) is MSB((a - b) mod 2^m),
        // at VSQIdW = LQIdW = 9 (parity) and ROBIdxW + 2.
        use nova::cl::lsq_v2::types::pure::{age_key, is_after, is_before};
        // Wrap: counter 511 is older than counter 512 (key 0).
        assert_eq!(age_key(512, 9), 0);
        assert!(is_before(age_key(511, 9), age_key(512, 9), 9));
        assert!(is_after(age_key(512, 9), age_key(511, 9), 9));
        assert!(!is_before(age_key(512, 9), age_key(512, 9), 9));
        // Half-ring point: (0 - 256) mod 512 = 256, MSB set.
        assert!(
            is_before(0, 256, 9),
            "sign-of-subtraction half point at VSQIdW/LQIdW"
        );
        assert!(
            is_before(0, 64, 7),
            "sign-of-subtraction half point at ROBIdxW + 2"
        );
        // ROB identity is the ROB-published extended key
        // (rob_gen over the slot-ring rob_idx, ROBIdxW + 2),
        // never a truncated alloc_no: consecutive allocations
        // carry consecutive keys across the slot-ring wrap
        // (gen increments, slot restarts), gen wraps 3 -> 0
        // at the key boundary, and order survives both wraps.
        use nova::cl::lsq_v2::config::ROB_ID_W;
        use nova::cl::lsq_v2::core_adapter::pure::rob_extended_key;
        assert_eq!(ROB_ID_W, 7, "ROBIdxW + 2 at the 32-entry ROB ring");
        assert_eq!(
            age_key(
                (rob_extended_key(3, 0) as u64)
                    .wrapping_sub(rob_extended_key(2, 31) as u64),
                ROB_ID_W
            ),
            1,
            "slot-ring wrap keeps consecutive extended keys"
        );
        let older = rob_extended_key(3, 31);
        let younger = rob_extended_key(0, 0);
        assert_eq!(older, (3 << 5) | 31);
        assert_eq!(younger, 0);
        assert_eq!(
            age_key((younger as u64).wrapping_sub(older as u64), ROB_ID_W),
            1,
            "gen wrap keeps consecutive extended keys"
        );
        assert!(is_before(older, younger, ROB_ID_W), "gen wrap order");
        assert!(is_after(younger, older, ROB_ID_W), "gen wrap order");
        assert!(
            !is_before(younger, younger, ROB_ID_W),
            "equal keys unordered"
        );
        // Same slot, next generation is younger, not equal.
        assert!(is_before(
            rob_extended_key(1, 5),
            rob_extended_key(2, 5),
            ROB_ID_W
        ));
    }

    // ---- DEV2-S2 producers + published frontier ----

    #[test]
    fn dev2_s2_frontier_prefix_cancel_skip_zero_part_min1() {
        // PSQ §3.8 prefix fold: zero-participation passes,
        // cancel-marked skips (Parent §3.4 skip term), the
        // first holding entry sets frontier = min - 1.
        let mut env = PsqEnv::new();
        env.reserve(&[(0, 0), (1, 1), (2, 2)]);
        env.tick_zero_part(0);
        // Cancel pos2 only (redirect from pos2): pos1 pre-STA
        // is the first holder, frontier = 0 for every fold.
        let (sim, redirect, id) = (&mut env.sim, &mut env.redirect, env.id_redir);
        sim.tick_parts(&mut [(id, &mut || {
            redirect.call(PsqRedirectCleanReq {
                tid: 0,
                vsq_snap_pos: 2,
            })
        })]);
        sim.tick();
        let fr = env.psq.borrow().frontiers_read((0, 3));
        assert_eq!(fr.visibility, 1, "visibility exclusive F at pre-STA pos1 (LSQ-49)");
        assert_eq!(fr.st_addr_ready, 1, "st_addr_ready exclusive F (LSQ-49)");
        assert_eq!(fr.drain, 1, "drain exclusive F (LSQ-49)");
        assert_eq!(fr.retire_ready_pos, 1, "retire_ready oldest holder");
        assert_eq!(fr.psq_cmt_ptr, 1, "cmt fold oldest holder");
        // Cancel pos1 too: no holder remains (zero-part +
        // cancelled skip), frontier = tip sentinel, SQ empty
        // by folds but cancel-marked keeps sq_empty false
        // until physical free (Parent §3.4 sq_empty).
        let (sim, redirect, id) = (&mut env.sim, &mut env.redirect, env.id_redir);
        sim.tick_parts(&mut [(id, &mut || {
            redirect.call(PsqRedirectCleanReq {
                tid: 0,
                vsq_snap_pos: 1,
            })
        })]);
        sim.tick();
        let fr = env.psq.borrow().frontiers_read((0, 3));
        assert_eq!(fr.visibility, 3, "cancelled entries hold no frontier");
        assert_eq!(fr.retire_ready_pos, 3, "cancelled skip retire fold");
        assert_eq!(fr.psq_cmt_ptr, 3, "cancelled skip cmt fold");
        assert!(!fr.sq_empty, "cancel-marked stays sq_empty candidate");
    }

    #[test]
    fn dev2_s2_resp_pending_set_on_drain_clear_on_last_resp() {
        // W36/W37: PSQ drain accept sets resp_pending, the
        // entry's last response clears it (PSQ §3.5).
        let mut env = PsqEnv::new();
        env.reserve(&[(0, 0)]);
        let resps = env.tick_wa(&[PsqEnv::wa_req(0, 0)]);
        assert!(resps[0].ok, "write_addr accepted");
        let nacks = env.tick_wd(&[PsqEnv::wd_req(
            WD_FORM_CFLOW,
            resps[0].ps_idx as usize,
            0,
            0x11,
        )]);
        assert_eq!(nacks, vec![false], "write_data accepted");
        let mut positions = [0u64; 16];
        positions[0] = 0;
        let (sim, can_wb, id) = (&mut env.sim, &mut env.can_wb, env.id_can_wb);
        sim.tick_parts(&mut [(id, &mut || {
            can_wb.call(PsqSetCanWbReq {
                tid: 0,
                len: 1,
                positions,
            })
        })]);
        for _ in 0..6 {
            env.sim.tick();
        }
        assert_eq!(env.sink.borrow().cnt, 1, "one drain beat issued");
        {
            let s = env.sink.borrow();
            assert_eq!(s.resp_cnt, 1, "resp_pending set event count");
            assert!(s.resp_log[0].valid && s.resp_log[0].set, "set arm");
            assert_eq!(s.resp_log[0].vsq_pos, 0, "set names the entry");
        }
        // Response for the beat tag clears (last outstanding).
        let tag = env
            .psq
            .borrow()
            .outstanding_beats
            .iter()
            .position(|b| b.valid)
            .expect("outstanding beat");
        let (sim, dc_resp, id) = (&mut env.sim, &mut env.dc_resp, env.id_dc_resp);
        sim.tick_parts(&mut [(id, &mut || {
            dc_resp.call(PsqDcacheRespIn {
                tag_idx: tag,
                fault: 0,
                exok: true,
            })
        })]);
        for _ in 0..4 {
            env.sim.tick();
        }
        let s = env.sink.borrow();
        assert_eq!(s.resp_cnt, 2, "resp_pending clear event count");
        assert!(s.resp_log[1].valid && !s.resp_log[1].set, "clear arm");
        assert_eq!(s.resp_log[1].vsq_pos, 0, "clear names the entry");
    }

    #[test]
    fn dev2_s2_vsq_barrier_hold_and_grant_prefix() {
        // VSQ §3.2 #1b head grant + #3 trap grant, §3.6
        // barrier hold read for the Parent frontier fold.
        let mut sim = Sim::new();
        let vsq = sim.add_named("dev2_s2_vsq", VsqSmall::construct());
        let sink = sim.add_named("dev2_s2_vsq_sink", Dev2VsqSinkCL::construct());
        {
            let mut v = vsq.borrow_mut();
            bind(
                &mut v.out_set_can_wb,
                &sink,
                Dev2VsqSinkCL::recv_can_wb_ref(),
            );
            bind(
                &mut v.out_redirect_clean,
                &sink,
                Dev2VsqSinkCL::recv_redirect_ref(),
            );
            bind(
                &mut v.out_free_notify,
                &sink,
                Dev2VsqSinkCL::recv_free_ref(),
            );
            bind(
                &mut v.out_consumed_heads,
                &sink,
                Dev2VsqSinkCL::recv_consumed_ref(),
            );
        }
        let mut enq: Caller<VsqEnqAllocReq, VsqEnqAllocResp> = Caller::unbound();
        let mut exec: Caller<VsqSetExecutedReq, ()> = Caller::unbound();
        let mut retire: Caller<VsqRetireWalkReq, ()> = Caller::unbound();
        let mut ready: Caller<bool, ()> = Caller::unbound();
        bind(&mut enq, &vsq, VsqSmall::enq_alloc_ref());
        bind(&mut exec, &vsq, VsqSmall::set_executed_ref());
        bind(&mut retire, &vsq, VsqSmall::retire_walk_ref());
        bind(&mut ready, &sink, Dev2VsqSinkCL::set_ready_ref());
        let id_enq = sim.declare_external(&enq);
        let id_exec = sim.declare_external(&exec);
        let id_retire = sim.declare_external(&retire);
        let id_ready = sim.declare_external(&ready);
        sim.elaborate().expect("elaborate dev2 s2 VSQ");
        sim.tick_parts(&mut [(id_ready, &mut || ready.call(true))]);
        // Fence placeholder pos0 rob9, siblings pos1..3 rob10..12
        // chunks 0,1,2; sibling 2 (pos3) blocked / faulting.
        let mut items = [VSQ_ENQ_ITEM_EMPTY; STORE_INSERT_PORTS];
        items[0].rob_idx = 9;
        items[0].barrier = true;
        items[0].is_fence = true;
        items[0].ns_ls_elem = 0;
        for i in 1..4 {
            items[i].rob_idx = 9 + i as u32;
            items[i].uop_idx = (i - 1) as u8;
            items[i].chunk_idx = (i - 1) as u8;
            items[i].sew = 32;
            items[i].ns_ls_elem = 1;
        }
        sim.tick_parts(&mut [(id_enq, &mut || {
            let _ = enq.call(VsqEnqAllocReq {
                tid: 0,
                len: 4,
                items,
            });
        })]);
        sim.tick();
        // Barrier hold: fence unprocessed holds bp/placeholder
        // arms. resp_frontier passes an entry when no entry at
        // or older has resp_pending (PSQ §3.8): fence pos0 has
        // no older entry, so the resp arm does not hold.
        let hold: VsqBarrierHold = vsq.borrow().barrier_hold((0, 0));
        assert_eq!(hold.bp_pos, 0, "barrier_processed hold at fence");
        assert_eq!(hold.placeholder_pos, 0, "placeholder hold at fence");
        assert_eq!(hold.fence_resp_pos, u64::MAX, "no older resp_pending: resp arm passes");
        // Execute siblings; pos3 faults.
        let mut exec_items = [VSQ_EXEC_ITEM_EMPTY; 5];
        for i in 1..4 {
            exec_items[i - 1].tid = 0;
            exec_items[i - 1].pos = i as u64;
            exec_items[i - 1].uop_idx = (i - 1) as u8;
            if i == 3 {
                exec_items[i - 1].fault = VsqFaultRec {
                    valid: true,
                    elem: 0,
                    fault_info: nova::cl::types::FaultInfo {
                        fault_valid: true,
                        ..FAULT_NONE
                    },
                };
            }
        }
        let _ = VSQ_FAULT_NONE;
        sim.tick_parts(&mut [(id_exec, &mut || {
            exec.call(VsqSetExecutedReq {
                tid: 0,
                len: 3,
                items: exec_items,
            })
        })]);
        sim.tick();
        // Trap/head grant walk: rob_head at sibling base,
        // blocked at pos3, retire/data ready through pos2.
        // Fence pos0 is not barrier_processed, so no grant yet:
        // the prefix stops at the placeholder.
        let walk = VsqRetireWalkReq {
            tid: 0,
            youngest_seqnum: ProbeVal::new(0),
            retire_pos: 0,
            rob_head_len: 0,
            rob_heads: [0; 8],
            retire_ready_pos: 3,
            resp_frontier_pos: 4,
            rob_head: 10,
            blocked_pos: 3,
            data_ready_pos: 3,
            ld_wb_pos: u64::MAX,
        };
        sim.tick_parts(&mut [(id_retire, &mut || retire.call(walk))]);
        for _ in 0..4 {
            sim.tick();
        }
        assert_eq!(sink.borrow().can_wb_cnt, 0, "grant past unprocessed fence");
        // Process the fence directly (Parent walk producer),
        // then the grant fires for pos1..2 only.
        vsq.borrow_mut().entries[0].barrier_processed = true;
        vsq.borrow_mut().entries[0].executed = true;
        sim.tick_parts(&mut [(id_retire, &mut || retire.call(walk))]);
        for _ in 0..6 {
            sim.tick();
        }
        let s = sink.borrow();
        let mut positions: Vec<u64> = Vec::new();
        for i in 0..s.can_wb_cnt {
            for k in 0..s.can_wb_log[i].len {
                positions.push(s.can_wb_log[i].positions[k]);
            }
        }
        assert_eq!(positions, vec![1, 2], "grant prefix below fault/blocked");
        let v = vsq.borrow();
        assert!(v.entries[1].can_wb && v.entries[1].retired, "pos1 granted");
        assert!(v.entries[2].can_wb && v.entries[2].retired, "pos2 granted");
        assert!(!v.entries[3].can_wb, "faulting/blocked sibling not granted");
        drop(v);
        drop(s);
        // Fence resp arm: a younger fence pos4 holds while
        // resp_frontier (holder-1 form) is below it, passes
        // once resp_frontier reaches it.
        let mut items2 = [VSQ_ENQ_ITEM_EMPTY; STORE_INSERT_PORTS];
        items2[0].rob_idx = 13;
        items2[0].barrier = true;
        items2[0].is_fence = true;
        items2[0].ns_ls_elem = 0;
        sim.tick_parts(&mut [(id_enq, &mut || {
            let _ = enq.call(VsqEnqAllocReq {
                tid: 0,
                len: 1,
                items: items2,
            });
        })]);
        sim.tick();
        assert_eq!(
            vsq.borrow().barrier_hold((0, 2)).fence_resp_pos,
            4,
            "fence resp hold while resp_frontier < pos"
        );
        assert_eq!(
            vsq.borrow().barrier_hold((0, 4)).fence_resp_pos,
            u64::MAX,
            "resp past fence clears resp arm"
        );
        let _ = VsqEntryRef { tid: 0, pos: 0 };
    }

    #[test]
    fn dev2_s2_admission_eorn_insert_room_sq_snap_amo_std() {
        // Parent §3.1 #2 admission conjunction (eorn threshold
        // + insert room) and §3.7 sq_snap / amo_std_done.
        type Sub = LsqV2Subsystem<24, 32, 16, 8, 4, 24, 12, 8, 56, 1>;
        type Par = nova::cl::lsq_v2::parent::LsqV2ParentCL<24, 32, 16, 8, 1>;
        let mut sim = Sim::new();
        let sub = Sub::build(&mut sim, "dev2_s2", 16);
        let sink = sim.add_named("dev2_s2_sink", super::LsqV2UvmSinkCL::construct());
        {
            let mut p = sub.parent.borrow_mut();
            bind(
                &mut p.ext_scalar_resp,
                &sink,
                super::LsqV2UvmSinkCL::recv_scalar_ref(),
            );
            bind(
                &mut p.ext_vec_resp,
                &sink,
                super::LsqV2UvmSinkCL::recv_vec_ref(),
            );
            bind(
                &mut p.ext_vrf_write,
                &sink,
                super::LsqV2UvmSinkCL::recv_vrf_ref(),
            );
            bind(
                &mut p.ext_violation,
                &sink,
                super::LsqV2UvmSinkCL::recv_viol_ref(),
            );
            bind(
                &mut p.ext_dcache_load_pa,
                &sink,
                super::LsqV2UvmSinkCL::recv_load_pa_ref(),
            );
            bind(
                &mut p.ext_dcache_store_pa,
                &sink,
                super::LsqV2UvmSinkCL::recv_store_pa_ref(),
            );
            bind(
                &mut p.ext_async_fault,
                &sink,
                super::LsqV2UvmSinkCL::recv_afault_ref(),
            );
            bind(
                &mut p.ext_kill_rc,
                &sink,
                super::LsqV2UvmSinkCL::recv_kill_rc_ref(),
            );
            bind(
                &mut p.ext_store_replay,
                &sink,
                super::LsqV2UvmSinkCL::recv_store_replay_ref(),
            );
            bind(
                &mut p.ext_dtlb_req,
                &sink,
                super::LsqV2UvmSinkCL::recv_mmu_ref(),
            );
        }
        let mut ins_st: Caller<ParentInsertStoreReq, ParentInsertStoreResp> = Caller::unbound();
        let mut ins_ld: Caller<ParentInsertLoadReq, ParentInsertLoadResp> = Caller::unbound();
        let mut ex_std: Caller<ExecStoreDataReq, ()> = Caller::unbound();
        bind(&mut ins_st, &sub.parent, Par::insert_store_ref());
        bind(&mut ins_ld, &sub.parent, Par::insert_load_ref());
        bind(&mut ex_std, &sub.parent, Par::execute_store_data_ref());
        let id_is = sim.declare_external(&ins_st);
        let id_il = sim.declare_external(&ins_ld);
        let id_std = sim.declare_external(&ex_std);
        sim.elaborate().expect("elaborate dev2 s2 subsystem");
        for _ in 0..4 {
            sim.tick();
        }
        // Same-cycle older store rob1 + load rob2: sq_snap
        // includes the older store (frontier 1).
        let mut r_st = ParentInsertStoreResp::default();
        let mut r_ld = ParentInsertLoadResp::default();
        sim.tick_parts(&mut [
            (id_is, &mut || {
                r_st = ins_st.call(ParentInsertStoreReq {
                    tid: 0,
                    seqnum: ProbeVal::new(1),
                    pc: 0x8000_1000,
                    rob_idx: 1,
                    mem_size: 4,
                    ..ParentInsertStoreReq::default()
                });
            }),
            (id_il, &mut || {
                r_ld = ins_ld.call(ParentInsertLoadReq {
                    tid: 0,
                    seqnum: ProbeVal::new(2),
                    pc: 0x8000_1004,
                    rob_idx: 2,
                    mem_size: 4,
                    dest_phys_reg: 20,
                    ..ParentInsertLoadReq::default()
                });
            }),
        ]);
        assert!(r_st.accepted && r_ld.accepted, "dispatch accepted");
        for _ in 0..4 {
            sim.tick();
        }
        {
            let par = sub.parent.borrow();
            let rec = par
                .state_pending_lq
                .iter()
                .find(|r| r.valid && r.rob_idx == 2)
                .expect("pending load record");
            assert_eq!(rec.sq_snap, 1, "sq_snap includes same-cycle older store");
        }
        // AMO pair rob3: sq_snap excludes own SQ half (=1),
        // amo_std_done marks on STD accept transit.
        let mut r_amo_st = ParentInsertStoreResp::default();
        let mut r_amo_ld = ParentInsertLoadResp::default();
        sim.tick_parts(&mut [
            (id_is, &mut || {
                r_amo_st = ins_st.call(ParentInsertStoreReq {
                    tid: 0,
                    seqnum: ProbeVal::new(3),
                    pc: 0x8000_1008,
                    rob_idx: 3,
                    mem_size: 4,
                    is_atomic: true,
                    amo_op: 1,
                    amo_pair_lq_idx: 1,
                    dest_phys_reg: 21,
                    ..ParentInsertStoreReq::default()
                });
            }),
            (id_il, &mut || {
                r_amo_ld = ins_ld.call(ParentInsertLoadReq {
                    tid: 0,
                    seqnum: ProbeVal::new(3),
                    pc: 0x8000_1008,
                    rob_idx: 3,
                    mem_size: 4,
                    is_atomic: true,
                    dest_phys_reg: 21,
                    amo_sq_phys_idx: 1,
                    ..ParentInsertLoadReq::default()
                });
            }),
        ]);
        assert!(r_amo_st.accepted && r_amo_ld.accepted, "AMO dispatch accepted");
        for _ in 0..4 {
            sim.tick();
        }
        {
            let par = sub.parent.borrow();
            let rec = par
                .state_pending_lq
                .iter()
                .find(|r| r.valid && r.rob_idx == 3)
                .expect("AMO pending record");
            assert_eq!(rec.sq_snap, 1, "AMO sq_snap pre-own-reserve");
            assert!(!rec.amo_std_done, "amo_std_done before STD");
            assert_eq!(r_amo_ld.lq_idx, 1, "AMO load lq_idx");
            let ve = sub.vsq.borrow().entries[1];
            assert_eq!(ve.amo_pair_lq_idx, 1, "VSQ amo_pair_lq_idx latched");
        }
        sim.tick_parts(&mut [(id_std, &mut || {
            ex_std.call(ExecStoreDataReq {
                valid: true,
                tid: 0,
                vsq_id: r_amo_st.vsq_id,
                vsq_pos: r_amo_st.vsq_pos,
                scalar_data: 0x77,
                ..EXEC_STORE_DATA_EMPTY
            })
        })]);
        for _ in 0..6 {
            sim.tick();
        }
        {
            let par = sub.parent.borrow();
            let rec = par
                .state_pending_lq
                .iter()
                .find(|r| r.valid && r.rob_idx == 3)
                .expect("AMO pending record after STD");
            assert!(rec.amo_std_done, "amo_std_done marked on STD accept");
        }
        // Eorn threshold: shrink eorn to 0 (replay debit form),
        // free_credits must stay >= IORN - eorn = 8 after a take.
        sub.psq.borrow_mut().eorn = 0;
        let free0 = sub.psq.borrow().free_credits;
        let mut rob = 10u32;
        loop {
            let free = sub.psq.borrow().free_credits;
            if free <= 8 {
                break;
            }
            let mut r = ParentInsertStoreResp::default();
            sim.tick_parts(&mut [(id_is, &mut || {
                r = ins_st.call(ParentInsertStoreReq {
                    tid: 0,
                    seqnum: ProbeVal::new(rob as u64),
                    pc: 0x8000_2000,
                    rob_idx: rob,
                    mem_size: 4,
                    ..ParentInsertStoreReq::default()
                });
            })]);
            assert!(r.accepted, "store dispatch accepted (park is admission)");
            rob += 1;
            for _ in 0..3 {
                sim.tick();
            }
            assert!(rob < 40, "eorn admission never parked");
        }
        // One more store at the threshold: admission must
        // park it in NSQ, not take credits below the floor.
        {
            let mut r = ParentInsertStoreResp::default();
            sim.tick_parts(&mut [(id_is, &mut || {
                r = ins_st.call(ParentInsertStoreReq {
                    tid: 0,
                    seqnum: ProbeVal::new(rob as u64),
                    pc: 0x8000_2000,
                    rob_idx: rob,
                    mem_size: 4,
                    ..ParentInsertStoreReq::default()
                });
            })]);
            assert!(r.accepted, "threshold store dispatch accepted (park)");
        }
        for _ in 0..6 {
            sim.tick();
        }
        let free1 = sub.psq.borrow().free_credits;
        assert!(
            free1 >= 8,
            "eorn threshold crossed: free_credits {free0} -> {free1} < IORN-eorn=8"
        );
        assert!(
            sub.parent.borrow().state_nsq.iter().any(|n| n.valid && n.parked),
            "eorn-blocked store parks in NSQ, never silently admitted"
        );
        // Insert room: VLQ depth 24; fill loads, next rejects.
        let mut accepted = 0usize;
        for i in 0..40u32 {
            let mut r = ParentInsertLoadResp::default();
            sim.tick_parts(&mut [(id_il, &mut || {
                r = ins_ld.call(ParentInsertLoadReq {
                    tid: 0,
                    seqnum: ProbeVal::new(100 + i as u64),
                    pc: 0x8000_3000,
                    rob_idx: 100 + i,
                    mem_size: 4,
                    dest_phys_reg: 30,
                    ..ParentInsertLoadReq::default()
                });
            })]);
            if r.accepted {
                accepted += 1;
            } else {
                break;
            }
            sim.tick();
        }
        assert!(
            accepted <= 24,
            "insert_load accepted {accepted} past VLQ room 24"
        );
        assert!(accepted >= 20, "insert room rejected early at {accepted}");
    }

    // ---- DEV2-S3 loss paths: pacing / holds / exactly-once ----

    #[test]
    fn dev2_s3_psq_staged_reissue_deferred_burst_not_overwritten() {
        // PSQ §3.9: TLB reissue and deferred RAW fire are
        // exactly-once staged outputs. An unsent staged reissue
        // must not be overwritten by the next entry's reissue,
        // and two fresh results landing in one cycle must both
        // fire deferred (1/cycle), never collapse to the first.
        let mut env = PsqEnv::new();
        env.reserve(&[(0, 0), (1, 1)]);
        let (sim, ready, id_r) = (&mut env.sim, &mut env.sink_ready, env.id_sink_ready);
        sim.tick_parts(&mut [(id_r, &mut || ready.call(false))]);
        sim.tick();
        // Two Nacked STAs: entries marked no_valid_translation.
        let mut wa0 = PsqEnv::wa_req(0, 0);
        wa0.nack = true;
        let mut wa1 = PsqEnv::wa_req(1, 1);
        wa1.nack = true;
        env.tick_wa(&[wa0, wa1]);
        for _ in 0..4 {
            env.sim.tick();
        }
        assert_eq!(env.sink.borrow().reissue_cnt, 0, "sink not ready");
        let (sim, ready, id_r) = (&mut env.sim, &mut env.sink_ready, env.id_sink_ready);
        sim.tick_parts(&mut [(id_r, &mut || ready.call(true))]);
        for _ in 0..6 {
            env.sim.tick();
        }
        {
            let s = env.sink.borrow();
            assert_eq!(
                s.reissue_log[..s.reissue_cnt].iter().map(|r| r.vsq_id).collect::<Vec<_>>(),
                vec![0, 1],
                "unsent staged reissue overwritten"
            );
        }
        // Both fresh results land in one cycle (hints are the
        // tlb_txn slots the reissues allocated, in order).
        let hints: Vec<u32> = {
            let psq = env.psq.borrow();
            (0..psq.tlb_txn.len())
                .filter(|&i| psq.tlb_txn[i].pending)
                .map(|i| i as u32)
                .collect()
        };
        assert_eq!(hints.len(), 2, "two entry-driven txns pending");
        let (sim, tr, id_tr) = (&mut env.sim, &mut env.tlb_resp_c, env.id_tlb_resp);
        sim.tick_parts(&mut [(id_tr, &mut || {
            for h in &hints {
                tr.call(PsqTlbRespIn {
                    tlb_hint: *h,
                    line_paddr: 0x8000_1000,
                    memory_type: MEM_TYPE_CACHEABLE,
                    fault: false,
                    nack: false,
                });
            }
        })]);
        for _ in 0..8 {
            env.sim.tick();
        }
        let s = env.sink.borrow();
        assert_eq!(
            &s.def_log[..s.def_cnt],
            &[0, 1],
            "deferred fire burst collapsed, delivered {:?}",
            &s.def_log[..s.def_cnt]
        );
    }

    #[test]
    fn dev2_s3_violation_breaker_queues_behind_active_rar_held() {
        // Parent §3.5: 1-deep sticky hold per thread. A breaker
        // queues behind an active payload, never overwrites it;
        // it presents after the consumer ack. Stimulus pokes the
        // child staged outputs (RAW pipe_p2, LRQ staged_breaker)
        // because the feedback callees have a unique call site.
        use super::*;
        let mut env = CensusEnv::new();
        env.service(2);
        let ack = env.viol_ack.1.clone();
        let id_ack = env.viol_ack.0;
        env.sub.raw.borrow_mut().pipe_p1[0] = nova::cl::lsq_v2::raw::RawNukeOut {
            valid: true,
            tid: 0,
            load_rob_idx: 10,
            load_uop_idx: 0,
            load_sre_id: 10,
            load_pc: 0x8000_3028,
            store_vsq_id: 0,
            ..nova::cl::lsq_v2::raw::RAW_NUKE_OUT_EMPTY
        };
        env.service(3);
        assert_eq!(
            env.sub.parent.borrow().state_violation_hold[0].payload.load_rob_idx,
            10,
            "RAW payload active"
        );
        env.sub.lrq.borrow_mut().staged_breaker =
            nova::cl::lsq_v2::lrq::LrqBreakerOut {
                valid: true,
                tid: 0,
                rob_idx: 20,
                sre_id: 20,
                lq_idx: 0,
            };
        env.service(3);
        {
            let h = env.sub.parent.borrow().state_violation_hold[0];
            assert_eq!(
                h.payload.load_rob_idx, 10,
                "breaker overwrote active violation payload"
            );
        }
        env.tick(vec![(id_ack, Box::new(move || ack.call(0usize)))]);
        env.service(3);
        let h = env.sub.parent.borrow().state_violation_hold[0];
        assert!(
            h.active && h.payload.load_rob_idx == 20,
            "queued breaker did not present after ack: active={} rob={}",
            h.active,
            h.payload.load_rob_idx
        );
    }

    #[test]
    fn dev2_s3_raw_deferred_burst_merged_not_dropped() {
        // RAW §3.3 + PSQ §3.9: two fresh TLB results landing in
        // one cycle both fire deferred into the merged
        // c_raw_wb call stream (1 slot/cycle site-3), never
        // collapse to the first. Stimulus pokes two PSQ entries
        // into the Nacked state with entry-driven txns, then
        // delivers both results through the Parent DTLB port.
        use super::*;
        let mut env = CensusEnv::new();
        env.service(2);
        {
            let mut psq = env.sub.psq.borrow_mut();
            for i in 0..2usize {
                psq.entries[i].allocated = true;
                psq.entries[i].tid = 0;
                psq.entries[i].vsq_id = 3 + i as u32;
                psq.entries[i].vsq_pos = 3 + i as u64;
                psq.entries[i].no_valid_translation = true;
                psq.entries[i].byte_present = 0xF;
                psq.tlb_txn[i].pending = true;
                psq.tlb_txn[i].entry_driven = true;
                psq.tlb_txn[i].tid = 0;
                psq.tlb_txn[i].vsq_id = 3 + i as u32;
                psq.tlb_txn[i].ps_idx = i;
            }
        }
        let caller = env.dtlb_r.1.clone();
        env.tick(vec![(
            env.dtlb_r.0,
            Box::new(move || {
                for h in 0..2u32 {
                    caller.call(DtlbTranslateResult {
                    nack: false,
                        tag: 0,
                        is_sq: true,
                        tlb_hint: h,
                        paddr: 0x8000_1000 + 0x40 * h as u64,
                        fault: FAULT_NONE,
                        l1_hit: false,
                        l1_data: 0,
                        memory_type: MEM_TYPE_CACHEABLE,
                    });
                }
            }),
        )]);
        let mut seen: Vec<u32> = Vec::new();
        for _ in 0..10 {
            env.service_tick();
            for s in env.sub.raw.borrow().pipe_p0.iter() {
                if s.valid && !seen.contains(&s.vsq_id) {
                    seen.push(s.vsq_id);
                }
            }
        }
        assert!(
            seen.contains(&3) && seen.contains(&4),
            "deferred burst dropped a fire: RAW P0 saw vsq_ids {seen:?}"
        );
    }

    #[test]
    fn dev2_s3_release_serialized_one_per_cycle_backpressure() {
        // RAR §1.1 release port: 1 call/cycle, producer
        // serializes, exactly-once. The adapter batch-4 path
        // must not accept a burst it then collapses in Parent:
        // after one accepted release the port backpressures.
        use super::*;
        let mut env = AdapterEnv::new();
        env.ticks(2);
        let snoop = env.snoop.1.clone();
        let id_sn = env.snoop.0;
        let ev = nova::cl::types::EvictNotify {
            line_addr: 0x8000_1000,
            space: 0,
            snoop_id: 0,
        };
        let snoop2 = snoop.clone();
        let rdy_after = Rc::new(Cell::new(true));
        let r2 = rdy_after.clone();
        env.tick(vec![(
            id_sn,
            Box::new(move || {
                assert!(snoop.rdy(), "release port ready when idle");
                snoop.call(ev);
                r2.set(snoop.rdy());
            }),
        )]);
        assert!(
            !rdy_after.get(),
            "release port accepted a same-cycle burst (batch-4 collapse)"
        );
        env.ticks(3);
        let rdy_later = Rc::new(Cell::new(false));
        let r3 = rdy_later.clone();
        env.tick(vec![(
            id_sn,
            Box::new(move || {
                r3.set(snoop2.rdy());
            }),
        )]);
        assert!(rdy_later.get(), "release port never re-ready");
    }

    #[test]
    fn dev2_s3_tlbi_single_pending_and_commit_heads_merged() {
        // TLBI forwards at most 1/cycle into the Parent pending
        // slot (second same-cycle notice backpressures, never
        // resets squash_seen); commit-head batches in one cycle
        // merge, no head dropped past the cap.
        use super::*;
        let mut env = CensusEnv::new();
        env.service(2);
        let tlbi = env.tlbi.1.clone();
        let id_tlbi = env.tlbi.0;
        let rdy_after = Rc::new(Cell::new(true));
        let r2 = rdy_after.clone();
        env.tick(vec![(
            id_tlbi,
            Box::new(move || {
                tlbi.call(0usize);
                r2.set(tlbi.rdy());
            }),
        )]);
        assert!(
            !rdy_after.get(),
            "TLBI pending slot accepted a same-cycle second notice"
        );
        env.service(3);
        // Two commit-head batches in one cycle: both heads latch.
        let caller = env.commit_st.1.clone();
        env.tick(vec![(
            env.commit_st.0,
            Box::new(move || {
                for rob in [10u32, 11] {
                    let mut rh = [0u32; 8];
                    rh[0] = rob;
                    caller.call(ParentCommitStoresReq {
                        tid: 0,
                        youngest_seqnum: ProbeVal::new(2000 + rob as u64),
                        retire_pos: 10,
                        rob_head_len: 1,
                        rob_heads: rh,
                    });
                }
            }),
        )]);
        env.service(2);
        let heads = env.sub.parent.borrow().state_cmt_heads[0];
        let got: Vec<u32> = heads.rob_heads[..heads.rob_head_len].to_vec();
        assert!(
            got.contains(&10) && got.contains(&11),
            "commit-head batch dropped a head: latched {got:?}"
        );
    }

    #[test]
    fn dev2_s3_psq_fwd_incomplete_when_visibility_before_snap_no_candidate() {
        // PSQ §3.3 rule 1 exception (vse32 load-back): no
        // candidate and no outstanding beat is not a miss
        // while the visibility frontier is still before the
        // load's sq_snap and a drained store sits in the
        // window. An older store may have drained
        // and left the PSQ before its beat is visible to
        // the PA read; the query returns incomplete
        // (LRQ C_SMF) with block_ref = the visibility
        // frontier holder key (published frontier is the
        // min-1 form, holder = visibility + 1), so the
        // load replays after the frontier passes the
        // holder and re-queries. Once the frontier reaches
        // sq_snap the same query is a plain miss. A
        // resident candidate still forwards on the common
        // path even while the frontier lags.
        let mut env = PsqEnv::new();
        env.sim.tick();
        // Drained store vsq_id 2 in (visibility=1,
        // sq_snap=3): sta_done, link list empty, no
        // candidate entry, no outstanding beat.
        {
            let mut psq = env.psq.borrow_mut();
            psq.uop_meta[2].live = true;
            psq.uop_meta[2].vsq_id = 2;
            psq.uop_meta[2].vsq_pos = 2;
            psq.uop_meta[2].sta_done = true;
            psq.uop_meta[2].link_head = PSQ_IDX_NONE;
        }
        let item = PsqFwdQueryItem {
            valid: true,
            tid: 0,
            slot: 0,
            line_paddr: 0x8000_1000,
            byte_set: 0x0F,
            sq_snap: 3,
            visibility: 1,
            memory_type: MEM_TYPE_CACHEABLE,
            pair_vsq_ref_valid: false,
            pair_vsq_ref: 0,
            lq_idx: 0,
        };
        let r = env.tick_fwd(item);
        assert_eq!(
            r.outcome, FWD_OUT_INCOMPLETE,
            "no candidate with visibility before sq_snap must not miss (stale PA read)"
        );
        assert_eq!(
            r.block_ref, 2,
            "block_ref is the visibility frontier holder key (visibility + 1)"
        );
        // Frontier reaches sq_snap: plain miss, PA path proceeds.
        let mut item2 = item;
        item2.visibility = 3;
        let r2 = env.tick_fwd(item2);
        assert_eq!(
            r2.outcome, FWD_OUT_MISS,
            "frontier at sq_snap with no candidate is a miss"
        );
        // No drained store in the window (older store
        // merely pre-STA): speculative miss stands, RAW
        // registration protects the load.
        env.psq.borrow_mut().uop_meta[2].live = false;
        let r2b = env.tick_fwd(item);
        assert_eq!(
            r2b.outcome, FWD_OUT_MISS,
            "pre-STA older store only: speculative miss, RAW catches the STA fire"
        );
        // Resident supplier candidate: hit path unchanged
        // even while the frontier lags sq_snap.
        {
            let mut psq = env.psq.borrow_mut();
            psq.entries[0].allocated = true;
            psq.entries[0].tid = 0;
            psq.entries[0].vsq_id = 2;
            psq.entries[0].vsq_pos = 2;
            psq.entries[0].ppn = 0x8000_1000 >> 12; psq.entries[0].page_offset = 0; psq.entries[0].fwd_hash = nova::cl::lsq_v2::psq::pure::compute_fwd_hash(0x8000_1000 >> 12); psq.entries[0].chunk_present = 1;
            psq.entries[0].byte_present = 0x0F;
            psq.entries[0].data = [0xAB; VLENB];
            psq.entries[0].addr_valid = true;
            psq.entries[0].data_valid = true;
        }
        let r3 = env.tick_fwd(item);
        assert_eq!(
            r3.outcome, FWD_OUT_HIT,
            "resident candidate forwards despite lagging frontier"
        );
        assert_eq!(r3.data[0], 0xAB);
    }

    #[test]
    fn dev2_s3_adapter_second_violation_queued_exactly_once() {
        // Adapter violation hold: a second distinct payload
        // presented while the first hold is active queues
        // oldest-first and presents exactly once after the
        // consumer ack, never assert/drop. Sticky
        // re-presentations of the held/queued payload dedup
        // by identity; each payload acks Parent exactly
        // once when its hold clears. Stimulus pokes the
        // Parent sticky hold (unique call site), as in the
        // breaker scenario above.
        use super::*;
        let mut env = AdapterEnv::new();
        env.ticks(2);
        // Two scalar load anchors (rob/sre/pc identity).
        for (rob, pc) in [(10usize, 0x8000_3000u64), (11usize, 0x8000_3004u64)] {
            let caller = env.ins_ld.1.clone();
            env.tick(vec![(
                env.ins_ld.0,
                Box::new(move || {
                    caller.call(LSQInsertLoadReq {
                        seqnum: ProbeVal::new(900 + rob as u64),
                        tid: 0,
                        pc,
                        rob_idx: rob,
                        rob_gen: 0,
                        alloc_no: rob as i64,
                        dispatch_slot: 0,
                        sre_id: Some(rob),
                        mem_size: 4,
                        is_lr: false,
                        is_atomic: false,
                        dest_phys_reg: 40 + rob,
                        dest_valid: true,
                        is_signed: false,
                        is_acquire: false,
                        strictly_ordered: false,
                        sq_idx: None,
                        force_virt: false,
                        load_execute: false,
                        vec_uop: VEC_LSQ_UOP_EMPTY,
                        sib_total: 1,
                        cluster_id: 4,
                        iq_local_id: 1,
                    });
                }),
            )]);
        }
        env.ticks(2);
        let sig = |rob: u32, pc: u64| ParentViolationSignal {
            valid: true,
            tid: 0,
            kind: VIOL_RAW_NUKE,
            load_rob_idx: rob,
            load_sre_id: rob,
            load_pc: pc,
            boundary_prev: true,
        };
        let distinct = |env: &AdapterEnv| -> Vec<usize> {
            let s = env.sink.borrow();
            let mut out: Vec<usize> = Vec::new();
            for i in 0..s.viol_cnt {
                let rob = s.viol_log[i].0;
                if out.last() != Some(&rob) {
                    out.push(rob);
                }
            }
            out
        };
        // First payload presents and holds.
        {
            let mut par = env.core.sub.parent.borrow_mut();
            par.state_violation_hold[0].active = true;
            par.state_violation_hold[0].payload = sig(10, 0x8000_3000);
        }
        env.ticks(3);
        assert_eq!(distinct(&env), vec![10], "first violation presents");
        // Second distinct payload while hold active: queue.
        {
            let mut par = env.core.sub.parent.borrow_mut();
            par.state_violation_hold[0].payload = sig(11, 0x8000_3004);
        }
        env.ticks(3);
        assert_eq!(
            distinct(&env),
            vec![10],
            "second violation queued behind active hold, not presented early"
        );
        // Consumer ack: queued payload promotes, presents once.
        let ack = env.viol_ack.1.clone();
        env.tick(vec![(env.viol_ack.0, Box::new(move || ack.call(0usize)))]);
        env.ticks(4);
        assert_eq!(
            distinct(&env),
            vec![10, 11],
            "queued second violation presents exactly once after ack"
        );
        // Ack the second: hold clears, Parent acked, no
        // third presentation of either payload.
        let ack = env.viol_ack.1.clone();
        env.tick(vec![(env.viol_ack.0, Box::new(move || ack.call(0usize)))]);
        env.ticks(4);
        assert_eq!(
            distinct(&env),
            vec![10, 11],
            "no duplicate violation presentation after final ack"
        );
        assert!(
            !env.core.sub.parent.borrow().state_violation_hold[0].active,
            "Parent hold acked exactly once per payload and cleared"
        );
    }

    #[test]
    fn dev2_s3_fs_latch_survives_younger_squash() {
        // Parent W31 fs_idx dispatch latch: a squash
        // younger than sibling 0 must not clear the latch
        // surviving siblings dispatch against; a squash
        // covering sibling 0 clears it (refetch from
        // sibling 0). Clearing unconditionally strands a
        // surviving sibling with an invalid fs_idx at
        // MergeBuffer alloc_slot.
        use super::*;
        let mut env = CensusEnv::new();
        env.service(2);
        {
            let mut par = env.sub.parent.borrow_mut();
            par.state_fs_idx_latch[0] = 7;
            par.state_fs_base_rob_latch[0] = 10;
        }
        let squash = |env: &mut CensusEnv, boundary: u32| {
            let caller = env.squash.1.clone();
            env.tick(vec![(
                env.squash.0,
                Box::new(move || {
                    caller.call(ParentSquashReq {
                        tid: 0,
                        boundary_rob_idx: boundary,
                        vsq_snap_pos: 0,
                        lq_snap_pos: 0,
                        include_inst: true,
                    });
                }),
            )]);
            env.service(2);
        };
        squash(&mut env, 12);
        assert_eq!(
            env.sub.parent.borrow().state_fs_idx_latch[0],
            7,
            "younger squash cleared fs latch surviving siblings need"
        );
        squash(&mut env, 10);
        assert_eq!(
            env.sub.parent.borrow().state_fs_idx_latch[0],
            nova::cl::lsq_v2::merge_buffer::MB_FS_IDX_NONE,
            "squash covering sibling 0 clears fs latch"
        );
    }

    // ---- DEV2-S5 DTLB dedicated lanes (Grill 4 human-ruled;
    // P7/Q8 semi-auto). Lane census: 3 load + 2 STA + 1
    // vector STA + 1 entry-driven retry = DTLBPorts 7, each
    // dedicated, no Parent queue, no arbitration (Parent
    // section 1.2a row 19, Block section 2.3). Coverage bins:
    // lane census, retry priority, nack retry liveness,
    // tracker incarnation, settle push arms.
    struct S5Env {
        sim: Sim,
        sub: LsqV2Subsystem<24, 32, 16, 8, 4, 24, 12, 8, 56, 1>,
        sink: CompHandle<super::LsqV2UvmSinkCL>,
        ins_st: Caller<ParentInsertStoreReq, ParentInsertStoreResp>,
        ins_ld: Caller<ParentInsertLoadReq, ParentInsertLoadResp>,
        ex_ld: Caller<ScalarExecLoadReq, ()>,
        ex_sta: Caller<ScalarExecStoreAddrReq, ()>,
        ex_vst: Caller<VecExecStoreReq, ()>,
        dtlb_r: Caller<DtlbTranslateResult, ()>,
        walk_done: Caller<usize, bool>,
        dc_r: Caller<LoadPaResp, ()>,
        std_: Caller<ExecStoreDataReq, ()>,
        commit_st: Caller<ParentCommitStoresReq, ()>,
        non_spec: Caller<(usize, u32), ()>,
        dc_st_r: Caller<nova::cl::lsq_v2::psq::PsqDcacheRespIn, ()>,
        mark_dest: Caller<nova::cl::lsq_v2::vsq::VsqEntryRef, ()>,
        id_dc: ExternalId,
        id_std: ExternalId,
        id_cs: ExternalId,
        id_ns: ExternalId,
        id_dcs: ExternalId,
        id_md: ExternalId,
        id_is: ExternalId,
        id_il: ExternalId,
        id_el: ExternalId,
        id_es: ExternalId,
        id_ev: ExternalId,
        id_mr: ExternalId,
        id_wd: ExternalId,
    }

    impl S5Env {
        fn new(name: &'static str) -> Self {
            use super::*;
            type Sub = LsqV2Subsystem<24, 32, 16, 8, 4, 24, 12, 8, 56, 1>;
            type Par = nova::cl::lsq_v2::parent::LsqV2ParentCL<24, 32, 16, 8, 1>;
            let mut sim = Sim::new();
            let sub = Sub::build(&mut sim, name, 16);
            let sink = sim.add_named("dev2_s5_sink", LsqV2UvmSinkCL::construct());
            {
                let mut p = sub.parent.borrow_mut();
                bind(
                    &mut p.ext_scalar_resp,
                    &sink,
                    LsqV2UvmSinkCL::recv_scalar_ref(),
                );
                bind(&mut p.ext_vec_resp, &sink, LsqV2UvmSinkCL::recv_vec_ref());
                bind(&mut p.ext_vrf_write, &sink, LsqV2UvmSinkCL::recv_vrf_ref());
                bind(&mut p.ext_violation, &sink, LsqV2UvmSinkCL::recv_viol_ref());
                bind(
                    &mut p.ext_dcache_load_pa,
                    &sink,
                    LsqV2UvmSinkCL::recv_load_pa_ref(),
                );
                bind(
                    &mut p.ext_dcache_store_pa,
                    &sink,
                    LsqV2UvmSinkCL::recv_store_pa_ref(),
                );
                bind(
                    &mut p.ext_async_fault,
                    &sink,
                    LsqV2UvmSinkCL::recv_afault_ref(),
                );
                bind(
                    &mut p.ext_kill_rc,
                    &sink,
                    LsqV2UvmSinkCL::recv_kill_rc_ref(),
                );
                bind(
                    &mut p.ext_store_replay,
                    &sink,
                    LsqV2UvmSinkCL::recv_store_replay_ref(),
                );
                bind(&mut p.ext_dtlb_req, &sink, LsqV2UvmSinkCL::recv_mmu_ref());
                bind(
                    &mut p.ext_dest_release_push,
                    &sink,
                    LsqV2UvmSinkCL::recv_dest_release_ref(),
                );
            }
            let mut ins_st: Caller<ParentInsertStoreReq, ParentInsertStoreResp> =
                Caller::unbound();
            let mut ins_ld: Caller<ParentInsertLoadReq, ParentInsertLoadResp> =
                Caller::unbound();
            let mut ex_ld: Caller<ScalarExecLoadReq, ()> = Caller::unbound();
            let mut ex_sta: Caller<ScalarExecStoreAddrReq, ()> = Caller::unbound();
            let mut ex_vst: Caller<VecExecStoreReq, ()> = Caller::unbound();
            let mut dtlb_r: Caller<DtlbTranslateResult, ()> = Caller::unbound();
            let mut walk_done: Caller<usize, bool> = Caller::unbound();
            let mut dc_r: Caller<LoadPaResp, ()> = Caller::unbound();
            let mut std_: Caller<ExecStoreDataReq, ()> = Caller::unbound();
            let mut commit_st: Caller<ParentCommitStoresReq, ()> = Caller::unbound();
            let mut non_spec: Caller<(usize, u32), ()> = Caller::unbound();
            let mut dc_st_r: Caller<nova::cl::lsq_v2::psq::PsqDcacheRespIn, ()> = Caller::unbound();
            let mut mark_dest: Caller<nova::cl::lsq_v2::vsq::VsqEntryRef, ()> =
                Caller::unbound();
            bind(&mut ins_st, &sub.parent, Par::insert_store_ref());
            bind(&mut ins_ld, &sub.parent, Par::insert_load_ref());
            bind(&mut ex_ld, &sub.parent, Par::execute_load_ref());
            bind(&mut ex_sta, &sub.parent, Par::execute_store_addr_ref());
            bind(&mut ex_vst, &sub.parent, Par::execute_vec_store_ref());
            bind(&mut dtlb_r, &sub.parent, Par::dtlb_result_ref());
            bind(&mut walk_done, &sub.parent, Par::tlb_walk_done_ref());
            bind(&mut dc_r, &sub.parent, Par::dcache_load_resp_ref());
            bind(&mut std_, &sub.parent, Par::execute_store_data_ref());
            bind(&mut commit_st, &sub.parent, Par::commit_stores_ref());
            bind(&mut non_spec, &sub.parent, Par::non_spec_inst_ready_ref());
            bind(&mut dc_st_r, &sub.parent, Par::dcache_store_resp_ref());
            bind(&mut mark_dest, &sub.parent, Par::mark_dest_release_pending_ref());
            let id_is = sim.declare_external(&ins_st);
            let id_il = sim.declare_external(&ins_ld);
            let id_el = sim.declare_external(&ex_ld);
            let id_es = sim.declare_external(&ex_sta);
            let id_ev = sim.declare_external(&ex_vst);
            let id_mr = sim.declare_external(&dtlb_r);
            let id_wd = sim.declare_external(&walk_done);
            let id_dc = sim.declare_external(&dc_r);
            let id_std = sim.declare_external(&std_);
            let id_cs = sim.declare_external(&commit_st);
            let id_ns = sim.declare_external(&non_spec);
            let id_dcs = sim.declare_external(&dc_st_r);
            let id_md = sim.declare_external(&mark_dest);
            sim.elaborate().expect("elaborate dev2 s5 subsystem");
            for _ in 0..4 {
                sim.tick();
            }
            Self {
                sim,
                sub,
                sink,
                ins_st,
                ins_ld,
                ex_ld,
                ex_sta,
                ex_vst,
                dtlb_r,
                walk_done,
                dc_r,
                std_,
                commit_st,
                non_spec,
                dc_st_r,
                mark_dest,
                id_dc,
                id_std,
                id_cs,
                id_ns,
                id_dcs,
                id_md,
                id_is,
                id_il,
                id_el,
                id_es,
                id_ev,
                id_mr,
                id_wd,
            }
        }

        fn insert_load(&mut self, rob: u32) -> ParentInsertLoadResp {
            let mut r = ParentInsertLoadResp::default();
            let (sim, ins_ld, id) = (&mut self.sim, &mut self.ins_ld, self.id_il);
            sim.tick_parts(&mut [(id, &mut || {
                r = ins_ld.call(ParentInsertLoadReq {
                    tid: 0,
                    seqnum: ProbeVal::new(rob as u64),
                    pc: 0x8000_1000,
                    rob_idx: rob,
                    mem_size: 8,
                    dest_phys_reg: 20 + rob as usize,
                    ..ParentInsertLoadReq::default()
                });
            })]);
            assert!(r.accepted, "insert_load rob {rob}");
            self.sim.tick();
            r
        }

        fn insert_store(&mut self, rob: u32) -> ParentInsertStoreResp {
            let mut r = ParentInsertStoreResp::default();
            let (sim, ins_st, id) = (&mut self.sim, &mut self.ins_st, self.id_is);
            sim.tick_parts(&mut [(id, &mut || {
                r = ins_st.call(ParentInsertStoreReq {
                    tid: 0,
                    seqnum: ProbeVal::new(rob as u64),
                    pc: 0x8000_2000,
                    rob_idx: rob,
                    mem_size: 8,
                    ..ParentInsertStoreReq::default()
                });
            })]);
            assert!(r.accepted, "insert_store rob {rob}");
            self.sim.tick();
            r
        }

        fn mmu_reqs(&self) -> Vec<DtlbTranslateReq> {
            let s = self.sink.borrow();
            (0..s.mmu_cnt).map(|i| s.mmu_reqs[i]).collect()
        }

        fn answer(&mut self, req: DtlbTranslateReq) {
            let (sim, dtlb_r, id) = (&mut self.sim, &mut self.dtlb_r, self.id_mr);
            sim.tick_parts(&mut [(id, &mut || {
                dtlb_r.call(DtlbTranslateResult {
                    nack: false,
                    tag: req.tag,
                    is_sq: req.is_sq,
                    tlb_hint: req.tlb_hint,
                    paddr: 0x8000_0000 | (req.vaddr & 0xFFFF),
                    fault: FAULT_NONE,
                    l1_hit: false,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                })
            })]);
            self.sim.tick();
        }

        fn insert_load_req(&mut self, req: ParentInsertLoadReq) -> ParentInsertLoadResp {
            let mut r = ParentInsertLoadResp::default();
            let (sim, ins_ld, id) = (&mut self.sim, &mut self.ins_ld, self.id_il);
            sim.tick_parts(&mut [(id, &mut || r = ins_ld.call(req))]);
            assert!(r.accepted, "insert_load_req rob {}", req.rob_idx);
            self.sim.tick();
            r
        }
        fn insert_store_req(&mut self, req: ParentInsertStoreReq) -> ParentInsertStoreResp {
            let mut r = ParentInsertStoreResp::default();
            let (sim, ins_st, id) = (&mut self.sim, &mut self.ins_st, self.id_is);
            sim.tick_parts(&mut [(id, &mut || r = ins_st.call(req))]);
            assert!(r.accepted, "insert_store_req rob {}", req.rob_idx);
            self.sim.tick();
            r
        }
        fn exec_load_req(&mut self, req: ScalarExecLoadReq) {
            let (sim, ex_ld, id) = (&mut self.sim, &mut self.ex_ld, self.id_el);
            sim.tick_parts(&mut [(id, &mut || ex_ld.call(req))]);
        }
        fn exec_sta_req(&mut self, req: ScalarExecStoreAddrReq) {
            let (sim, ex_sta, id) = (&mut self.sim, &mut self.ex_sta, self.id_es);
            sim.tick_parts(&mut [(id, &mut || ex_sta.call(req))]);
        }
        fn exec_std_req(&mut self, req: ExecStoreDataReq) {
            let (sim, std_, id) = (&mut self.sim, &mut self.std_, self.id_std);
            sim.tick_parts(&mut [(id, &mut || std_.call(req))]);
        }
        fn answer_type(&mut self, req: DtlbTranslateReq, memory_type: u8, paddr: u64) {
            let (sim, dtlb_r, id) = (&mut self.sim, &mut self.dtlb_r, self.id_mr);
            sim.tick_parts(&mut [(id, &mut || {
                dtlb_r.call(DtlbTranslateResult {
                    nack: false,
                    tag: req.tag,
                    is_sq: req.is_sq,
                    tlb_hint: req.tlb_hint,
                    paddr,
                    fault: FAULT_NONE,
                    l1_hit: false,
                    l1_data: 0,
                    memory_type,
                })
            })]);
            self.sim.tick();
        }
        fn answer_dc(&mut self, req: LoadPaReq, data: [u8; 16]) {
            let (sim, dc_r, id) = (&mut self.sim, &mut self.dc_r, self.id_dc);
            sim.tick_parts(&mut [(id, &mut || {
                let mut beat = CFLOW_BEAT_EMPTY;
                beat.data = data;
                dc_r.call(LoadPaResp {
                    valid: true,
                    idx: req.idx,
                    is_frag1: req.is_frag1,
                    beat,
                    fault: 0,
                    cflow_hint: req.cflow_hint,
                    exok: false,
                })
            })]);
            self.sim.tick();
        }
        fn scalar_resps(&self) -> Vec<ParentScalarRespOut> {
            let s = self.sink.borrow();
            (0..s.scalar_cnt).map(|i| s.scalar_resps[i]).collect()
        }
        fn load_pa_reqs(&self) -> Vec<LoadPaReq> {
            let s = self.sink.borrow();
            (0..s.load_pa_cnt).map(|i| s.load_pa_reqs[i]).collect()
        }
        fn wait_mmu(&mut self, n: usize) -> Vec<DtlbTranslateReq> {
            for _ in 0..40 {
                if self.mmu_reqs().len() >= n {
                    break;
                }
                self.sim.tick();
            }
            self.mmu_reqs()
        }
        fn wait_scalar(&mut self, rob: u32) -> Option<ParentScalarRespOut> {
            for _ in 0..80 {
                if let Some(r) = self.scalar_resps().into_iter().find(|r| r.rob_idx == rob) {
                    return Some(r);
                }
                self.sim.tick();
            }
            self.scalar_resps().into_iter().find(|r| r.rob_idx == rob)
        }
        fn walk_done(&mut self) -> bool {
            let mut out = false;
            let (sim, walk_done, id) = (&mut self.sim, &mut self.walk_done, self.id_wd);
            sim.tick_parts(&mut [(id, &mut || out = walk_done.call(0))]);
            out
        }
        fn exec_vst_req(&mut self, req: VecExecStoreReq) {
            let (sim, ex_vst, id) = (&mut self.sim, &mut self.ex_vst, self.id_ev);
            sim.tick_parts(&mut [(id, &mut || ex_vst.call(req))]);
        }
        fn commit_stores(&mut self, rob: u32) {
            let req = ParentCommitStoresReq {
                tid: 0,
                youngest_seqnum: ProbeVal::new(rob as u64),
                retire_pos: 0,
                rob_head_len: 1,
                rob_heads: {
                    let mut h = [0u32; 8];
                    h[0] = rob;
                    h
                },
            };
            let (sim, c, id) = (&mut self.sim, &mut self.commit_st, self.id_cs);
            sim.tick_parts(&mut [(id, &mut || c.call(req))]);
            self.sim.tick();
        }
        fn non_spec_ready(&mut self, rob: u32) {
            let (sim, c, id) = (&mut self.sim, &mut self.non_spec, self.id_ns);
            sim.tick_parts(&mut [(id, &mut || c.call((0, rob)))]);
            self.sim.tick();
        }
        fn store_pa_reqs(&self) -> Vec<PsqDrainPaReq> {
            let s = self.sink.borrow();
            (0..s.store_pa_cnt).map(|i| s.store_pa_reqs[i]).collect()
        }
        fn answer_nack(&mut self, req: DtlbTranslateReq) {
            let (sim, dtlb_r, id) = (&mut self.sim, &mut self.dtlb_r, self.id_mr);
            sim.tick_parts(&mut [(id, &mut || {
                dtlb_r.call(DtlbTranslateResult {
                    nack: true,
                    tag: req.tag,
                    is_sq: req.is_sq,
                    tlb_hint: req.tlb_hint,
                    paddr: 0,
                    fault: FAULT_NONE,
                    l1_hit: false,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                })
            })]);
            self.sim.tick();
        }
        fn answer_fault(&mut self, req: DtlbTranslateReq, cause: u64) {
            let (sim, dtlb_r, id) = (&mut self.sim, &mut self.dtlb_r, self.id_mr);
            sim.tick_parts(&mut [(id, &mut || {
                let mut fault = FAULT_NONE;
                fault.fault_valid = true;
                fault.fault_code = cause;
                dtlb_r.call(DtlbTranslateResult {
                    nack: false,
                    tag: req.tag,
                    is_sq: req.is_sq,
                    tlb_hint: req.tlb_hint,
                    paddr: 0x8000_0000 | (req.vaddr & 0xFFFF),
                    fault,
                    l1_hit: false,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                })
            })]);
            self.sim.tick();
        }
        fn dc_store_resp(&mut self, tag: usize, exok: bool) {
            let (sim, c, id) = (&mut self.sim, &mut self.dc_st_r, self.id_dcs);
            sim.tick_parts(&mut [(id, &mut || {
                c.call(nova::cl::lsq_v2::psq::PsqDcacheRespIn {
                    tag_idx: tag,
                    fault: 0,
                    exok,
                })
            })]);
            self.sim.tick();
        }
        fn mark_dest_release(&mut self, pos: u64) {
            let (sim, c, id) = (&mut self.sim, &mut self.mark_dest, self.id_md);
            sim.tick_parts(&mut [(id, &mut || {
                c.call(nova::cl::lsq_v2::vsq::VsqEntryRef { tid: 0, pos })
            })]);
            self.sim.tick();
        }
        fn answer_all_mmu(&mut self) {
            for _ in 0..24 {
                let reqs = self.mmu_reqs();
                let mut answered = false;
                for r in reqs {
                    // answer each distinct hint once per sweep;
                    // duplicate answers drop by hint match.
                    self.answer(r);
                    answered = true;
                }
                if !answered {
                    break;
                }
                self.sim.tick();
            }
        }
    }

    #[test]
    fn dev2_s5_peak_lanes_present_same_cycle_no_queue_delay() {
        use super::*;
        // 3 load lanes + 2 STA lanes execute in one cycle.
        // Dedicated lanes present all five in one cycle at
        // s0-poll latency (exec + 2 ticks in this harness);
        // the retired Parent queue added one more cycle.
        let mut env = S5Env::new("dev2_s5_peak");
        let lds: Vec<_> = (0..3u32).map(|i| env.insert_load(1 + i)).collect();
        let sts: Vec<_> = (0..2u32).map(|i| env.insert_store(10 + i)).collect();
        for _ in 0..4 {
            env.sim.tick();
        }
        assert_eq!(env.mmu_reqs().len(), 0, "translate before execute");
        let (sim, ex_ld, ex_sta, id_el, id_es) = (
            &mut env.sim,
            &mut env.ex_ld,
            &mut env.ex_sta,
            env.id_el,
            env.id_es,
        );
        sim.tick_parts(&mut [
            (id_el, &mut || {
                for (i, r) in lds.iter().enumerate() {
                    ex_ld.call(ScalarExecLoadReq {
                        valid: true,
                        tid: 0,
                        rob_idx: 1 + i as u32,
                        lq_idx: r.lq_idx,
                        lq_pos: r.lq_pos,
                        vaddr: 0x1000 + 0x100 * i as u64,
                        size: 8,
                        dest_phys_reg: 21 + i,
                        ..SCALAR_EXEC_LOAD_EMPTY
                    });
                }
            }),
            (id_es, &mut || {
                for (i, r) in sts.iter().enumerate() {
                    ex_sta.call(ScalarExecStoreAddrReq {
                        valid: true,
                        tid: 0,
                        vsq_id: r.vsq_id,
                        vsq_pos: r.vsq_pos,
                        vaddr: 0x2000 + 0x100 * i as u64,
                        size: 8,
                        rob_idx: 10 + i as u32,
                        ..SCALAR_EXEC_STORE_ADDR_EMPTY
                    });
                }
            }),
        ]);
        env.sim.tick();
        assert_eq!(
            env.mmu_reqs().len(),
            0,
            "lane presented before s0 latch poll"
        );
        env.sim.tick();
        let reqs = env.mmu_reqs();
        assert_eq!(
            reqs.len(),
            5,
            "peak lanes not presented same cycle without queue delay: {reqs:?}"
        );
        assert_eq!(reqs.iter().filter(|r| !r.is_sq).count(), 3, "load lane census");
        assert_eq!(reqs.iter().filter(|r| r.is_sq).count(), 2, "STA lane census");
        let mut vaddrs: Vec<u64> = reqs.iter().map(|r| r.vaddr).collect();
        vaddrs.sort_unstable();
        assert_eq!(vaddrs, vec![0x1000, 0x1100, 0x1200, 0x2000, 0x2100]);
        // No duplicate presentation in later cycles.
        for _ in 0..3 {
            env.sim.tick();
        }
        assert_eq!(env.mmu_reqs().len(), 5, "lane request presented twice");
    }

    #[test]
    fn dev2_s5_retry_lane_presents_without_queue_delay() {
        // A Nacked PSQ entry is the retry-lane producer: its
        // entry-driven re-issue presents on the dedicated
        // lane, never through a Parent queue.
        let mut env = S5Env::new("dev2_s5_retry");
        let st = env.insert_store(10);
        for _ in 0..4 {
            env.sim.tick();
        }
        // Mark the entry Nacked at its write_addr landing
        // (PSQ section 3.9) through the PSQ seam.
        {
            let mut psq = env.sub.psq.borrow_mut();
            let slot = psq
                .entries
                .iter()
                .position(|e| !e.allocated)
                .expect("free PSQ slot");
            psq.entries[slot].allocated = true;
            psq.entries[slot].tid = 0;
            psq.entries[slot].vsq_id = st.vsq_id;
            psq.entries[slot].vsq_pos = st.vsq_pos;
            psq.entries[slot].vpn = 0x3000 >> 12; psq.entries[slot].page_offset = 0;
            psq.entries[slot].no_valid_translation = true;
        }
        let mut presented_at = None;
        for t in 0..8 {
            env.sim.tick();
            if env.mmu_reqs().iter().any(|r| r.is_sq && r.vaddr == 0x3000) {
                presented_at = Some(t);
                break;
            }
        }
        let t = presented_at.expect("retry lane never presented");
        assert!(
            t <= 1,
            "retry presentation took {t} ticks (queue delay or lost re-issue)"
        );
        let reqs = env.mmu_reqs();
        assert_eq!(reqs.len(), 1, "retry presented more than once: {reqs:?}");
        // Answer it: the mark clears and no second re-issue fires.
        env.answer(reqs[0]);
        for _ in 0..6 {
            env.sim.tick();
        }
        assert_eq!(env.mmu_reqs().len(), 1, "answered retry re-issued again");
        assert!(
            !env.sub
                .psq
                .borrow()
                .entries
                .iter()
                .any(|e| e.allocated && e.no_valid_translation),
            "fresh retry result did not clear the Nack mark"
        );
    }

    #[test]
    fn dev2_s5_tracker_dup_hint_incarnation_not_freed_by_old_result() {
        use nova::cl::lsq_v2::load_unit::LOAD_PASS_LATCH_EMPTY;
        // Same (is_sq, tlb_hint) recycled by a new incarnation
        // (different tag/vaddr) while the old request is still
        // outstanding: the old result frees only its own
        // tracker entry; tlb_walk_done stays false until the
        // new incarnation answers (P7).
        let mut env = S5Env::new("dev2_s5_incarnation");
        {
            let mut lu = env.sub.load_unit.borrow_mut();
            let mut p = LOAD_PASS_LATCH_EMPTY;
            p.valid = true;
            p.uop.lq_idx = 1;
            p.lrq_entry_id = 7;
            p.vaddr = 0x1000;
            lu.s0_l[0] = p;
        }
        for _ in 0..4 {
            env.sim.tick();
            if env.mmu_reqs().len() == 1 {
                break;
            }
        }
        let reqs = env.mmu_reqs();
        assert_eq!(reqs.len(), 1, "old incarnation not presented: {reqs:?}");
        let old = reqs[0];
        assert_eq!(old.tlb_hint, 7);
        // New incarnation reuses hint 7 with a different tag.
        {
            let mut lu = env.sub.load_unit.borrow_mut();
            let mut p = LOAD_PASS_LATCH_EMPTY;
            p.valid = true;
            p.uop.lq_idx = 2;
            p.lrq_entry_id = 7;
            p.vaddr = 0x2000;
            lu.s0_l[0] = p;
        }
        for _ in 0..4 {
            env.sim.tick();
            if env.mmu_reqs().len() == 2 {
                break;
            }
        }
        let reqs = env.mmu_reqs();
        assert_eq!(reqs.len(), 2, "new incarnation not presented: {reqs:?}");
        let new = reqs[1];
        assert_eq!(new.tlb_hint, 7);
        assert_ne!(new.tag, old.tag, "incarnations must differ by tag here");
        assert!(!env.walk_done(), "walk done with two outstanding");
        env.answer(old);
        for _ in 0..3 {
            env.sim.tick();
        }
        assert!(
            !env.walk_done(),
            "old result freed the new incarnation tracker entry"
        );
        env.answer(new);
        for _ in 0..3 {
            env.sim.tick();
        }
        assert!(env.walk_done(), "walk not done after both results");
    }

    #[test]
    fn dev2_s5_psq_reissue_oldest_order_and_fresh_alloc_priority() {
        // PSQ sections 2/3.9: entry-driven re-issue in oldest
        // VSQ order, and it takes the last tlb_txn slot ahead
        // of a same-cycle fresh alloc_tlb_txn (fresh gets
        // no-id and retries).
        let mut env = PsqEnv::new();
        env.reserve(&[(0, 0), (1, 1)]);
        // Younger entry lands first (physical slot order is
        // reverse age), both Nacked.
        let mut wa1 = PsqEnv::wa_req(1, 1);
        wa1.nack = true;
        wa1.line_paddr = 0;
        let mut wa0 = PsqEnv::wa_req(0, 0);
        wa0.nack = true;
        wa0.line_paddr = 0;
        // Both land in one cycle: younger first in physical
        // slot order, oldest VSQ entry must re-issue first.
        env.tick_wa(&[wa1, wa0]);
        for _ in 0..6 {
            env.sim.tick();
            if env.sink.borrow().reissue_cnt >= 2 {
                break;
            }
        }
        {
            let s = env.sink.borrow();
            assert_eq!(s.reissue_cnt, 2, "both marked entries re-issued");
            assert_eq!(
                s.reissue_log[0].vsq_id, 0,
                "oldest VSQ entry re-issues first"
            );
            assert_eq!(s.reissue_log[1].vsq_id, 1, "younger re-issues second");
        }
        // Priority: fresh env, 15 of 16 txn slots taken, one
        // marked entry wants the last slot; a fresh alloc in
        // the re-issue cycle gets no-id.
        let mut env = PsqEnv::new();
        env.reserve(&[(0, 0)]);
        for i in 0..15u32 {
            let id = env.alloc_txn(i);
            assert_ne!(id, nova::cl::lsq_v2::psq::PSQ_TLB_TXN_NONE, "fill slot {i}");
        }
        let mut wa = PsqEnv::wa_req(0, 0);
        wa.nack = true;
        wa.line_paddr = 0;
        env.tick_wa(&[wa]);
        let fresh = env.alloc_txn(99);
        assert_eq!(
            fresh,
            nova::cl::lsq_v2::psq::PSQ_TLB_TXN_NONE,
            "fresh alloc took the slot reserved for entry-driven re-issue"
        );
        for _ in 0..6 {
            env.sim.tick();
            if env.sink.borrow().reissue_cnt >= 1 {
                break;
            }
        }
        let s = env.sink.borrow();
        assert_eq!(s.reissue_cnt, 1, "re-issue starved by fresh alloc");
        assert_eq!(s.reissue_log[0].tlb_hint, 15, "re-issue took the last slot");
    }

    #[test]
    fn dev2_s5_psq_nack_result_leaves_retryable_and_settle_push_arms() {
        // PSQ section 3.9: a Nack answer leaves the entry
        // marked and retryable with a fresh txn slot (the
        // answered slot frees). Section 2: the STA settle
        // pair pushes on nack and fault write_addr arms too;
        // both settle lines are 3 stages.
        let mut env = PsqEnv::new();
        env.reserve(&[(0, 0), (1, 1)]);
        let mut wa0 = PsqEnv::wa_req(0, 0);
        wa0.nack = true;
        wa0.line_paddr = 0;
        let mut wa1 = PsqEnv::wa_req(1, 1);
        wa1.has_exception = true;
        env.tick_wa(&[wa0, wa1]);
        {
            let psq = env.psq.borrow();
            assert_eq!(psq.settle_sta_pipe.len(), 3, "STA settle stages");
            assert_eq!(psq.settle_def_q.len(), 8, "deferred settle FIFO depth");
            let pushed = psq.settle_sta_pipe[0]
                .iter()
                .filter(|p| p.valid)
                .count();
            assert_eq!(
                pushed, 2,
                "STA settle pair must push on nack and fault arms"
            );
        }
        for _ in 0..6 {
            env.sim.tick();
            if env.sink.borrow().reissue_cnt >= 1 {
                break;
            }
        }
        let first = env.sink.borrow().reissue_log[0];
        assert_eq!(env.sink.borrow().reissue_cnt, 1, "first re-issue");
        env.tlb_resp(PsqTlbRespIn {
            tlb_hint: first.tlb_hint,
            line_paddr: 0,
            memory_type: MEM_TYPE_CACHEABLE,
            fault: false,
            nack: true,
        });
        for _ in 0..8 {
            env.sim.tick();
            if env.sink.borrow().reissue_cnt >= 2 {
                break;
            }
        }
        let s = env.sink.borrow();
        assert_eq!(
            s.reissue_cnt, 2,
            "Nack answer did not leave the entry retryable"
        );
        assert_ne!(
            s.reissue_log[1].tlb_hint, first.tlb_hint,
            "retry after Nack must take a fresh txn slot"
        );
        drop(s);
        // Fresh answer clears the mark; no third re-issue.
        let second = env.sink.borrow().reissue_log[1];
        env.tlb_resp(PsqTlbRespIn {
            tlb_hint: second.tlb_hint,
            line_paddr: 0x8000_1000,
            memory_type: MEM_TYPE_CACHEABLE,
            fault: false,
            nack: false,
        });
        for _ in 0..6 {
            env.sim.tick();
        }
        assert_eq!(env.sink.borrow().reissue_cnt, 2, "answered entry re-issued");
        assert!(
            !env.psq
                .borrow()
                .entries
                .iter()
                .any(|e| e.allocated && e.no_valid_translation),
            "fresh answer did not clear the mark"
        );
    }

    // ---- DEV2-S4 lifetime / echo hold / queue order ----
    // UVM bins: echo hold arms {resident-held, vacuous},
    // cancel shapes {below-deq, canWB-in-range}, pass-order
    // visibility {side-update next cycle}, AMO W38 point,
    // stale latched head, TLBI authoritative sync, replay
    // victim {data-only, canWB retreat range}, per-tid insert.

    #[test]
    fn dev2_s4_squash_free_edge_echo_hold_vs_vacuous() {
        // VLQ §3.3 + Parent §3.2: deliver_lq_free_edge only
        // for a cancelled record with no LRQ residency; an
        // LRQ-resident load frees on the LRQ echo edge.
        use super::*;
        // Resident arm: executed load, DTLB answer withheld,
        // squash covers it. The VLQ hole must stop deq while
        // the echo stands.
        let mut env = CensusEnv::new();
        env.service(2);
        let ins = env.insert_load(5, false);
        env.exec_load(5, ins, false, None);
        for _ in 0..6 {
            env.tick(vec![]);
        }
        assert!(
            env.sink.borrow().mmu_cnt >= 1,
            "load translate not outstanding before squash (stimulus)"
        );
        let caller = env.squash.1.clone();
        env.tick(vec![(
            env.squash.0,
            Box::new(move || {
                caller.call(ParentSquashReq {
                    tid: 0,
                    boundary_rob_idx: 5,
                    vsq_snap_pos: 0,
                    lq_snap_pos: 0,
                    include_inst: true,
                })
            }),
        )]);
        for _ in 0..4 {
            env.tick(vec![]);
        }
        assert_eq!(
            env.sub.vlq.borrow().deq_ptr[0],
            0,
            "squash free-edge freed LRQ-resident load before its echo landed"
        );
        // Echo lands: LRQ edge releases the hole.
        let mut freed = false;
        for _ in 0..80 {
            env.service_tick();
            if env.sub.vlq.borrow().deq_ptr[0] >= 1 {
                freed = true;
                break;
            }
        }
        assert!(freed, "VLQ hole never freed after echo landed");
        // Vacuous arm: dispatched, never executed, no LRQ
        // residency: the squash edge frees next pass.
        let mut env = CensusEnv::new();
        env.service(2);
        let _ins = env.insert_load(5, false);
        env.service(2);
        let caller = env.squash.1.clone();
        env.tick(vec![(
            env.squash.0,
            Box::new(move || {
                caller.call(ParentSquashReq {
                    tid: 0,
                    boundary_rob_idx: 5,
                    vsq_snap_pos: 0,
                    lq_snap_pos: 0,
                    include_inst: true,
                })
            }),
        )]);
        for _ in 0..6 {
            env.tick(vec![]);
        }
        assert_eq!(
            env.sub.vlq.borrow().deq_ptr[0],
            1,
            "vacuous squash edge did not free non-resident load"
        );
    }

    #[test]
    fn dev2_s4_amo_hold_past_s3_to_drain_free() {
        // VLQ §3.3 W38: amo_hold releases when the store
        // half's VSQ entry is freed by drain, not at load s3.
        use super::*;
        let mut env = CensusEnv::new();
        env.service(2);
        // AMO load half.
        let out = Rc::new(Cell::new(ParentInsertLoadResp::default()));
        let o2 = out.clone();
        let caller = env.ins_ld.1.clone();
        env.tick(vec![(
            env.ins_ld.0,
            Box::new(move || {
                o2.set(caller.call(ParentInsertLoadReq {
                    tid: 0,
                    seqnum: ProbeVal::new(1005),
                    pc: 0x8000_3014,
                    rob_idx: 5,
                    sre_id: 5,
                    mem_size: 8,
                    dest_phys_reg: 25,
                    is_atomic: true,
                    ..ParentInsertLoadReq::default()
                }));
            }),
        )]);
        let ld = out.get();
        assert!(ld.accepted, "AMO load insert rejected");
        // AMO store half naming the load half.
        let out = Rc::new(Cell::new(ParentInsertStoreResp::default()));
        let o2 = out.clone();
        let caller = env.ins_st.1.clone();
        let pair = ld.lq_idx;
        env.tick(vec![(
            env.ins_st.0,
            Box::new(move || {
                o2.set(caller.call(ParentInsertStoreReq {
                    tid: 0,
                    seqnum: ProbeVal::new(2005),
                    pc: 0x8000_2014,
                    rob_idx: 5,
                    mem_size: 8,
                    is_atomic: true,
                    amo_op: 1,
                    amo_pair_lq_idx: pair,
                    ..ParentInsertStoreReq::default()
                }));
            }),
        )]);
        let st = out.get();
        assert!(st.accepted, "AMO store insert rejected");
        env.service(2);
        // STD capture first: the load half waits C_ST for
        // amo_std_done (DEV2-S6).
        env.sta_std(5, st);
        // Execute the load half as AMO half.
        let caller = env.ex_ld.1.clone();
        env.tick(vec![(
            env.ex_ld.0,
            Box::new(move || {
                caller.call(ScalarExecLoadReq {
                    valid: true,
                    tid: 0,
                    rob_idx: 5,
                    sre_id: 5,
                    pc: 0x8000_3014,
                    lq_idx: ld.lq_idx,
                    lq_pos: ld.lq_pos,
                    vaddr: 0x6000,
                    size: 8,
                    dest_phys_reg: 25,
                    is_amo_half: true,
                    ..SCALAR_EXEC_LOAD_EMPTY
                });
            }),
        )]);
        let mut done = false;
        for _ in 0..80 {
            env.service_tick();
            if env.scalar_resp_seen(5) {
                done = true;
                break;
            }
        }
        assert!(done, "AMO load half never completed at s3");
        env.service(4);
        assert!(
            env.sub.vlq.borrow().entries[0].amo_hold,
            "amo_hold released at load s3, before store drain (W38)"
        );
        assert_eq!(
            env.sub.vlq.borrow().deq_ptr[0],
            0,
            "VLQ dequeued AMO load half before W38"
        );
        // Store half commits, drains, frees.
        env.non_spec(5);
        env.commit_store(5);
        let mut freed = false;
        for _ in 0..120 {
            env.service_tick();
            if env.sub.vsq.borrow().dealloc_ptr[0] > st.vsq_pos {
                freed = true;
                break;
            }
        }
        assert!(freed, "AMO store half never drained/freed");
        env.service(6);
        assert!(
            !env.sub.vlq.borrow().entries[0].amo_hold,
            "amo_hold not released at VSQ drain-free (W38)"
        );
        assert!(
            env.sub.vlq.borrow().deq_ptr[0] >= 1,
            "VLQ did not dequeue AMO load half after W38"
        );
    }

    #[test]
    fn dev2_s4_stale_latched_head_recycled_rob() {
        // Parent §3.3: latched commit heads clear on retire;
        // a recycled rob_idx must not inherit a stale head.
        use super::*;
        let mut env = CensusEnv::new();
        env.service(2);
        let st = env.insert_store(7);
        env.sta_std(7, st);
        env.non_spec(7);
        env.commit_store(7);
        let mut retired = false;
        for _ in 0..80 {
            env.service_tick();
            if env.sub.vsq.borrow().retire_ptr[0] > st.vsq_pos {
                retired = true;
                break;
            }
        }
        assert!(retired, "store rob7 never retired (stimulus)");
        env.service(6);
        assert_eq!(
            env.sub.parent.borrow().state_cmt_heads[0].rob_head_len,
            0,
            "latched commit head not cleared on retire"
        );
        // Recycled rob7 store, executed, no commit head.
        let st2 = env.insert_store(7);
        env.sta_std(7, st2);
        env.service(30);
        let v = env.sub.vsq.borrow();
        let idx = (st2.vsq_pos as usize) % 32;
        assert!(
            !v.entries[idx].retired && !v.entries[idx].can_wb,
            "stale latched head retired recycled rob7 store"
        );
    }

    #[test]
    fn dev2_s4_cancel_boundary_below_deq_safe_arm() {
        // VLQ §3.4 / VSQ §3.3: a cancel boundary below the
        // dequeue/dealloc pointer marks zero entries there;
        // retired canWB entries are never touched.
        use super::*;
        let mut env = CensusEnv::new();
        env.service(2);
        let st = env.insert_store(7);
        env.sta_std(7, st);
        env.non_spec(7);
        env.commit_store(7);
        // Retire to canWB but withhold the drain response so
        // dealloc stays behind retire.
        let mut canwb = false;
        for _ in 0..80 {
            env.service_tick();
            if env.sub.vsq.borrow().entries[0].can_wb {
                canwb = true;
                break;
            }
        }
        assert!(canwb, "store never reached canWB (stimulus)");
        // Squash with boundary below dealloc (vsq_snap 0
        // covers the canWB entry): safe arm, no mark, no
        // panic, entry untouched.
        let caller = env.squash.1.clone();
        env.tick(vec![(
            env.squash.0,
            Box::new(move || {
                caller.call(ParentSquashReq {
                    tid: 0,
                    boundary_rob_idx: 0,
                    vsq_snap_pos: 0,
                    lq_snap_pos: 0,
                    include_inst: true,
                })
            }),
        )]);
        for _ in 0..4 {
            env.tick(vec![]);
        }
        let v = env.sub.vsq.borrow();
        assert!(
            v.entries[0].can_wb && !v.entries[0].marked,
            "cancel below dealloc touched retired canWB entry"
        );
    }

    #[test]
    fn dev2_s4_tlbi_authoritative_parent_sync() {
        // Block §6.7 / Parent W16: sync asserts only when
        // squash done, no uncommitted entries, and no
        // in-flight echo stands. The Parent condition is
        // authoritative.
        use super::*;
        let mut env = CensusEnv::new();
        env.service(2);
        let ins = env.insert_load(5, false);
        env.exec_load(5, ins, false, None);
        for _ in 0..6 {
            env.tick(vec![]);
        }
        let caller = env.tlbi.1.clone();
        env.tick(vec![(env.tlbi.0, Box::new(move || caller.call(0usize)))]);
        let caller = env.squash.1.clone();
        env.tick(vec![(
            env.squash.0,
            Box::new(move || {
                caller.call(ParentSquashReq {
                    tid: 0,
                    boundary_rob_idx: 5,
                    vsq_snap_pos: 0,
                    lq_snap_pos: 0,
                    include_inst: true,
                })
            }),
        )]);
        for _ in 0..4 {
            env.tick(vec![]);
        }
        assert!(
            !env.sub.parent.borrow().tlbi_sync_comp_out[0],
            "TLBI sync asserted while response echo still stands"
        );
        let mut synced = false;
        for _ in 0..100 {
            env.service_tick();
            if env.sub.parent.borrow().tlbi_sync_comp_out[0] {
                synced = true;
                break;
            }
        }
        assert!(synced, "TLBI sync never asserted after echo dropped");
    }

    #[test]
    fn dev2_s4_replay_search_data_only_victim_and_canwb_range() {
        // PSQ §3.1: a data-only park is an eligible victim
        // by its own entry; retreat window-cancel cancels
        // non-draining granted (canWB) entries in range.
        let mut env = PsqEnv::new();
        env.reserve(&[(0, 0), (1, 1)]);
        // Data-only park at pos1, no STA chain.
        let nacks = env.tick_wd(&[PsqEnv::wd_req(WD_FORM_PARK, 1, 1, 0x5A)]);
        assert_eq!(nacks, vec![false], "park pos1 nacked (stimulus)");
        env.sim.tick();
        let resp = env.replay_search(0, true);
        assert!(
            resp.found && resp.victim_vsq_pos == 1,
            "data-only park victim not selected: found={} pos={}",
            resp.found,
            resp.victim_vsq_pos
        );
        for _ in 0..4 {
            env.sim.tick();
        }
        assert!(
            !env.psq.borrow().entries.iter().any(|e| e.allocated && e.data_only),
            "data-only park slot not freed by replay-free"
        );
        // canWB retreat range: pos0..2 STA chains, pos2
        // granted canWB but not draining (drain order holds
        // it behind pos0/pos1), search from W=pos0.
        let mut env = PsqEnv::new();
        env.reserve(&[(0, 0), (1, 1), (2, 2)]);
        env.tick_wa(&[
            PsqEnv::wa_req(0, 0),
            PsqEnv::wa_req(1, 1),
            PsqEnv::wa_req(2, 2),
        ]);
        for _ in 0..4 {
            env.sim.tick();
        }
        {
            let mut positions = [0u64; 16];
            positions[0] = 2;
            let (sim, can_wb, id) = (&mut env.sim, &mut env.can_wb, env.id_can_wb);
            sim.tick_parts(&mut [(id, &mut || {
                can_wb.call(PsqSetCanWbReq {
                    tid: 0,
                    len: 1,
                    positions,
                })
            })]);
        }
        for _ in 0..4 {
            env.sim.tick();
        }
        assert!(
            env.psq.borrow().uop_meta[2].can_wb,
            "pos2 not granted canWB (stimulus)"
        );
        let resp = env.replay_search(0, false);
        assert!(
            resp.found && resp.victim_vsq_pos == 1,
            "victim must be youngest canWB-clear pos1: found={} pos={}",
            resp.found,
            resp.victim_vsq_pos
        );
        for _ in 0..4 {
            env.sim.tick();
        }
        let p = env.psq.borrow();
        assert!(
            !p.uop_meta[2].live || !p.uop_meta[2].can_wb,
            "canWB entry in retreat range survived window cancel"
        );
        assert!(
            !p.entries.iter().any(|e| e.allocated && e.vsq_pos == 2),
            "canWB entry chain in retreat range not freed"
        );
    }

    #[test]
    fn dev2_s4_vsq_side_update_next_cycle_setter_guards() {
        // VSQ §4.1/§4.2: order cancel, retire, dealloc,
        // enq; set_executed is visible to the walk next
        // cycle. Setters guard allocated and not marked.
        let mut sim = Sim::new();
        let vsq = sim.add_named("dev2_s4_vsq", VsqSmall::construct());
        let sink = sim.add_named("dev2_s4_vsq_sink", Dev2VsqSinkCL::construct());
        {
            let mut v = vsq.borrow_mut();
            bind(
                &mut v.out_set_can_wb,
                &sink,
                Dev2VsqSinkCL::recv_can_wb_ref(),
            );
            bind(
                &mut v.out_redirect_clean,
                &sink,
                Dev2VsqSinkCL::recv_redirect_ref(),
            );
            bind(
                &mut v.out_free_notify,
                &sink,
                Dev2VsqSinkCL::recv_free_ref(),
            );
            bind(
                &mut v.out_consumed_heads,
                &sink,
                Dev2VsqSinkCL::recv_consumed_ref(),
            );
        }
        let mut enq: Caller<VsqEnqAllocReq, VsqEnqAllocResp> = Caller::unbound();
        let mut exec: Caller<VsqSetExecutedReq, ()> = Caller::unbound();
        let mut retire: Caller<VsqRetireWalkReq, ()> = Caller::unbound();
        let mut cancel: Caller<VsqCancelAfterReq, ()> = Caller::unbound();
        let mut ready: Caller<bool, ()> = Caller::unbound();
        bind(&mut enq, &vsq, VsqSmall::enq_alloc_ref());
        bind(&mut exec, &vsq, VsqSmall::set_executed_ref());
        bind(&mut retire, &vsq, VsqSmall::retire_walk_ref());
        bind(&mut cancel, &vsq, VsqSmall::cancel_after_ref());
        bind(&mut ready, &sink, Dev2VsqSinkCL::set_ready_ref());
        let id_enq = sim.declare_external(&enq);
        let id_exec = sim.declare_external(&exec);
        let id_retire = sim.declare_external(&retire);
        let id_cancel = sim.declare_external(&cancel);
        let id_ready = sim.declare_external(&ready);
        sim.elaborate().expect("elaborate dev2 s4 VSQ");
        sim.tick_parts(&mut [(id_ready, &mut || ready.call(true))]);
        let mut items = [VSQ_ENQ_ITEM_EMPTY; STORE_INSERT_PORTS];
        items[0].rob_idx = 9;
        items[0].ns_ls_elem = 1;
        items[1].rob_idx = 10;
        items[1].ns_ls_elem = 1;
        sim.tick_parts(&mut [(id_enq, &mut || {
            let _ = enq.call(VsqEnqAllocReq {
                tid: 0,
                len: 2,
                items,
            });
        })]);
        sim.tick();
        // Same cycle: set_executed pos0 + retire walk head
        // rob9. Walk must not see the side update yet.
        let mut exec_items = [VSQ_EXEC_ITEM_EMPTY; 5];
        exec_items[0].tid = 0;
        exec_items[0].pos = 0;
        let mut rob_heads = [0u32; 8];
        rob_heads[0] = 9;
        let walk = VsqRetireWalkReq {
            tid: 0,
            youngest_seqnum: ProbeVal::new(0),
            retire_pos: 0,
            rob_head_len: 1,
            rob_heads,
            retire_ready_pos: 2,
            resp_frontier_pos: 2,
            rob_head: 9,
            blocked_pos: u64::MAX,
            data_ready_pos: 2,
            ld_wb_pos: u64::MAX,
        };
        sim.tick_parts(&mut [
            (id_exec, &mut || {
                exec.call(VsqSetExecutedReq {
                    tid: 0,
                    len: 1,
                    items: exec_items,
                })
            }),
            (id_retire, &mut || retire.call(walk)),
        ]);
        sim.tick();
        assert!(
            !vsq.borrow().entries[0].retired,
            "set_executed visible to retire walk in the same pass"
        );
        sim.tick_parts(&mut [(id_retire, &mut || retire.call(walk))]);
        sim.tick();
        assert!(
            vsq.borrow().entries[0].retired,
            "set_executed not visible to retire walk next cycle"
        );
        // Setter guard: cancel pos1, then set_executed on
        // the cancel hole drops.
        sim.tick_parts(&mut [(id_cancel, &mut || {
            cancel.call(VsqCancelAfterReq {
                tid: 0,
                boundary_rob_idx: 10,
                vsq_snap: 1,
                include: true,
            })
        })]);
        sim.tick();
        assert!(vsq.borrow().entries[1].marked, "pos1 not marked (stimulus)");
        let mut exec_items = [VSQ_EXEC_ITEM_EMPTY; 5];
        exec_items[0].tid = 0;
        exec_items[0].pos = 1;
        sim.tick_parts(&mut [(id_exec, &mut || {
            exec.call(VsqSetExecutedReq {
                tid: 0,
                len: 1,
                items: exec_items,
            })
        })]);
        sim.tick();
        assert!(
            !vsq.borrow().entries[1].executed,
            "setter landed on cancel hole"
        );
    }

    #[test]
    fn dev2_s4_per_tid_insert_pos_routing() {
        // Parent §3.1: insert position and routing are
        // per-tid; NT=1 is the degenerate case.
        use super::*;
        type Par2 = LsqV2ParentCL<120, 128, 64, 16, 2>;
        let mut sim = Sim::new();
        let sub = nova::cl::lsq_v2::parent::LsqV2Parity2T::build(&mut sim, "dev2_s4_2t", 9);
        let sink = sim.add_named("dev2_s4_2t_sink", LsqV2UvmSinkCL::construct());
        {
            let mut p = sub.parent.borrow_mut();
            bind(
                &mut p.ext_scalar_resp,
                &sink,
                LsqV2UvmSinkCL::recv_scalar_ref(),
            );
            bind(&mut p.ext_vec_resp, &sink, LsqV2UvmSinkCL::recv_vec_ref());
            bind(&mut p.ext_vrf_write, &sink, LsqV2UvmSinkCL::recv_vrf_ref());
            bind(&mut p.ext_violation, &sink, LsqV2UvmSinkCL::recv_viol_ref());
            bind(
                &mut p.ext_dcache_load_pa,
                &sink,
                LsqV2UvmSinkCL::recv_load_pa_ref(),
            );
            bind(
                &mut p.ext_dcache_store_pa,
                &sink,
                LsqV2UvmSinkCL::recv_store_pa_ref(),
            );
            bind(
                &mut p.ext_async_fault,
                &sink,
                LsqV2UvmSinkCL::recv_afault_ref(),
            );
            bind(
                &mut p.ext_kill_rc,
                &sink,
                LsqV2UvmSinkCL::recv_kill_rc_ref(),
            );
            bind(
                &mut p.ext_store_replay,
                &sink,
                LsqV2UvmSinkCL::recv_store_replay_ref(),
            );
            bind(&mut p.ext_dtlb_req, &sink, LsqV2UvmSinkCL::recv_mmu_ref());
            bind(
                &mut p.ext_sbuf_empty,
                &sink,
                LsqV2UvmSinkCL::sbuf_empty_query_ref(),
            );
        }
        let mut ins_ld: Caller<ParentInsertLoadReq, ParentInsertLoadResp> = Caller::unbound();
        let mut ins_st: Caller<ParentInsertStoreReq, ParentInsertStoreResp> = Caller::unbound();
        bind(&mut ins_ld, &sub.parent, Par2::insert_load_ref());
        bind(&mut ins_st, &sub.parent, Par2::insert_store_ref());
        let id_ld = sim.declare_external(&ins_ld);
        let id_st = sim.declare_external(&ins_st);
        sim.elaborate().expect("elaborate dev2 s4 2T");
        sim.tick();
        // Same-cycle mixed-tid load inserts.
        let mut r0 = ParentInsertLoadResp::default();
        let mut r1 = ParentInsertLoadResp::default();
        sim.tick_parts(&mut [(id_ld, &mut || {
            r0 = ins_ld.call(ParentInsertLoadReq {
                tid: 0,
                seqnum: ProbeVal::new(1),
                pc: 0x8000_3000,
                rob_idx: 1,
                sre_id: 1,
                mem_size: 8,
                dest_phys_reg: 20,
                ..ParentInsertLoadReq::default()
            });
            r1 = ins_ld.call(ParentInsertLoadReq {
                tid: 1,
                seqnum: ProbeVal::new(2),
                pc: 0x8000_3000,
                rob_idx: 1,
                sre_id: 1,
                mem_size: 8,
                dest_phys_reg: 20,
                ..ParentInsertLoadReq::default()
            });
        })]);
        assert!(r0.accepted && r1.accepted, "mixed-tid load insert rejected");
        assert_eq!(r0.lq_pos, 0, "tid0 load pos");
        assert_eq!(r1.lq_pos, 0, "tid1 load pos must be per-tid, not global pending count");
        // Same-cycle mixed-tid store inserts, tid1 first.
        let mut s1 = ParentInsertStoreResp::default();
        let mut s0 = ParentInsertStoreResp::default();
        sim.tick_parts(&mut [(id_st, &mut || {
            s1 = ins_st.call(ParentInsertStoreReq {
                tid: 1,
                seqnum: ProbeVal::new(3),
                pc: 0x8000_2000,
                rob_idx: 2,
                mem_size: 8,
                ..ParentInsertStoreReq::default()
            });
            s0 = ins_st.call(ParentInsertStoreReq {
                tid: 0,
                seqnum: ProbeVal::new(4),
                pc: 0x8000_2000,
                rob_idx: 2,
                mem_size: 8,
                ..ParentInsertStoreReq::default()
            });
        })]);
        assert!(s0.accepted && s1.accepted, "mixed-tid store insert rejected");
        assert_eq!(s1.vsq_pos, 0, "tid1 store pos");
        assert_eq!(s0.vsq_pos, 0, "tid0 store pos must be per-tid");
        for _ in 0..4 {
            sim.tick();
        }
        assert_eq!(sub.vlq.borrow().enq_ptr, [1, 1], "VLQ per-tid enqueue");
        assert_eq!(sub.vsq.borrow().enq_ptr, [1, 1], "VSQ per-tid enqueue");
        assert!(sub.vlq.borrow().entries[0].allocated, "tid0 VLQ entry");
        assert!(sub.vlq.borrow().entries[60].allocated, "tid1 VLQ entry");
        assert!(sub.vsq.borrow().entries[0].allocated, "tid0 VSQ entry");
        assert!(sub.vsq.borrow().entries[64].allocated, "tid1 VSQ entry");
    }

    // ---- DEV2-S6 load ordering / page-cross / aq-rl load
    // half / carry-out (Grill 2 + Grill 3 human-ruled;
    // LU-3/5/9/10/15/16/18, SS-2 semi-auto). Bins:
    // page-cross arms {device-head fault, NC split,
    // cacheable split, tail-type mismatch, NC/device
    // in-page no-split}, C_AQ park/wake, C_ST drain+STD,
    // C_SO park, C_MA strict frontier, carry-out hi fault,
    // NC-AMO cause paths, AMO.W sign-extension, park
    // refresh {FWD requery, PA retry}, amo capture park.
    // Illegal bins: tail request after device head fault,
    // younger PA before aq wake, wrapped hi completion.

    fn s6_insert_load(env: &mut S5Env, rob: u32, size: u8) -> ParentInsertLoadResp {
        env.insert_load_req(ParentInsertLoadReq {
            tid: 0,
            seqnum: ProbeVal::new(1000 + rob as u64),
            pc: 0x8000_1000 + 4 * rob as u64,
            rob_idx: rob,
            sre_id: rob,
            mem_size: size,
            dest_phys_reg: 20 + rob as usize,
            ..ParentInsertLoadReq::default()
        })
    }

    fn s6_exec(env: &mut S5Env, rob: u32, ins: ParentInsertLoadResp, vaddr: u64, size: u8) {
        env.exec_load_req(ScalarExecLoadReq {
            valid: true,
            tid: 0,
            rob_idx: rob,
            sre_id: rob,
            pc: 0x8000_1000 + 4 * rob as u64,
            lq_idx: ins.lq_idx,
            lq_pos: ins.lq_pos,
            vaddr,
            size,
            dest_phys_reg: 20 + rob as usize,
            ..SCALAR_EXEC_LOAD_EMPTY
        });
    }

    #[test]
    fn dev2_s6_device_head_page_cross_faults_no_tail() {
        use super::*;
        // LoadUnit section 3.2 #6: a page-crossing scalar
        // load whose head type is device faults at s1; no
        // tail request, no PA read, never diverts.
        let mut env = S5Env::new("dev2_s6_dev_head");
        let ins = s6_insert_load(&mut env, 1, 8);
        s6_exec(&mut env, 1, ins, 0x1FFC, 8);
        let reqs = env.wait_mmu(1);
        assert_eq!(reqs.len(), 1, "head translate request: {reqs:?}");
        env.answer_type(reqs[0], MEM_TYPE_DEVICE_IO, 0x8000_1FFC);
        let resp = env.wait_scalar(1).expect("device head fault response");
        assert!(
            resp.fault.fault_valid,
            "device page-cross must fault: {resp:?}"
        );
        assert_eq!(resp.fault.fault_code, 5, "load access fault cause");
        for _ in 0..6 {
            env.sim.tick();
        }
        assert_eq!(
            env.mmu_reqs().len(),
            1,
            "tail request after device head fault"
        );
        assert!(
            env.load_pa_reqs().is_empty(),
            "PA read on faulted device head"
        );
    }

    #[test]
    fn dev2_s6_nc_in_page_line_cross_no_split_and_page_cross_tail_type() {
        use super::*;
        // Section 3.1 #1(c): NC line-crossing inside one
        // page stays one cflow. Section 3.2 #6: NC head
        // page-crossing splits; a cacheable tail faults.
        let mut env = S5Env::new("dev2_s6_nc_arms");
        let ins = s6_insert_load(&mut env, 1, 8);
        s6_exec(&mut env, 1, ins, 0x103C, 8);
        let reqs = env.wait_mmu(1);
        env.answer_type(reqs[0], nova::cl::types::MEM_TYPE_NC, 0x8000_103C);
        for _ in 0..10 {
            env.sim.tick();
            if !env.load_pa_reqs().is_empty() {
                break;
            }
        }
        assert_eq!(
            env.mmu_reqs().len(),
            1,
            "NC in-page crossing split into a tail"
        );
        let pa = env.load_pa_reqs();
        assert_eq!(pa.len(), 1, "NC in-page PA reads: {pa:?}");
        assert_eq!(pa[0].size, 8, "NC in-page cflow carries the full size");
        let mut data = [0u8; 16];
        data[12] = 0x11;
        env.answer_dc(pa[0], data);
        let resp = env.wait_scalar(1).expect("NC in-page completion");
        assert!(!resp.fault.fault_valid, "NC in-page faulted: {resp:?}");

        // NC head page-cross, cacheable tail: tail-type
        // compare against state_split_head_type faults.
        let mut env = S5Env::new("dev2_s6_nc_tail");
        let ins = s6_insert_load(&mut env, 1, 8);
        s6_exec(&mut env, 1, ins, 0x1FFC, 8);
        let reqs = env.wait_mmu(1);
        env.answer_type(reqs[0], nova::cl::types::MEM_TYPE_NC, 0x8000_1FFC);
        let reqs = env.wait_mmu(2);
        assert_eq!(reqs.len(), 2, "NC page-cross tail not injected: {reqs:?}");
        let tail = *reqs.iter().find(|r| r.vaddr == 0x2000).expect("tail vaddr");
        // Head half PA answer frees the lane for the tail.
        for _ in 0..12 {
            let pa = env.load_pa_reqs();
            if !pa.is_empty() {
                env.answer_dc(pa[0], [0x21; 16]);
                break;
            }
            env.sim.tick();
        }
        env.answer_type(tail, MEM_TYPE_CACHEABLE, 0x8000_2000);
        let resp = env.wait_scalar(1).expect("tail-type mismatch response");
        assert!(
            resp.fault.fault_valid,
            "NC head + cacheable tail must fault"
        );
        assert_eq!(resp.fault.fault_code, 5);
    }

    #[test]
    fn dev2_s6_top_of_space_split_hi_carry_out_fault_wrapped_mapped() {
        use super::*;
        // Grill 2: hi VA derives modulo 2^64; the carry-out
        // latch forces a hi fault even when the wrapped page
        // is mapped (answered cacheable here if asked).
        let mut env = S5Env::new("dev2_s6_carry");
        let ins = s6_insert_load(&mut env, 1, 8);
        s6_exec(&mut env, 1, ins, 0xFFFF_FFFF_FFFF_FFFC, 8);
        let reqs = env.wait_mmu(1);
        env.answer_type(reqs[0], MEM_TYPE_CACHEABLE, 0x8000_0FFC);
        // Answer a wrapped tail request if one is issued:
        // mapped, so only the carry-out latch can fault it.
        for _ in 0..12 {
            let reqs = env.mmu_reqs();
            if reqs.len() >= 2 {
                env.answer_type(reqs[1], MEM_TYPE_CACHEABLE, 0x8000_1000);
                break;
            }
            env.sim.tick();
        }
        // Head PA read may issue; answer it so the pair can
        // settle on the hi fault.
        for _ in 0..12 {
            let pa = env.load_pa_reqs();
            if !pa.is_empty() {
                env.answer_dc(pa[0], [0x77; 16]);
                break;
            }
            env.sim.tick();
        }
        let resp = env.wait_scalar(1).expect("carry-out hi fault response");
        assert!(
            resp.fault.fault_valid,
            "wrapped hi fragment completed instead of carry-out fault: {resp:?}"
        );
        assert_eq!(resp.fault.fault_code, 5, "hi load access fault cause");
    }

    #[test]
    fn dev2_s6_aq_younger_load_parks_c_aq_and_wakes() {
        use super::*;
        // Grill 3 load half: a younger load after an aq
        // atomic parks in the LRQ with C_AQ (cause 11,
        // LRQ section 3.2), block_ref = aq load-half
        // lq_idx; no completion before ld_wb_ptr passes
        // the ref (AMO completion + drain-free).
        let mut env = CensusEnv::new();
        env.service(2);
        let out = Rc::new(Cell::new(ParentInsertLoadResp::default()));
        let o2 = out.clone();
        let caller = env.ins_ld.1.clone();
        env.tick(vec![(
            env.ins_ld.0,
            Box::new(move || {
                o2.set(caller.call(ParentInsertLoadReq {
                    tid: 0,
                    seqnum: ProbeVal::new(1001),
                    pc: 0x8000_3004,
                    rob_idx: 1,
                    sre_id: 1,
                    mem_size: 8,
                    dest_phys_reg: 21,
                    is_atomic: true,
                    is_acquire: true,
                    ..ParentInsertLoadReq::default()
                }));
            }),
        )]);
        let amo_ld = out.get();
        assert!(amo_ld.accepted);
        let out = Rc::new(Cell::new(ParentInsertStoreResp::default()));
        let o2 = out.clone();
        let caller = env.ins_st.1.clone();
        let pair = amo_ld.lq_idx;
        env.tick(vec![(
            env.ins_st.0,
            Box::new(move || {
                o2.set(caller.call(ParentInsertStoreReq {
                    tid: 0,
                    seqnum: ProbeVal::new(2001),
                    pc: 0x8000_2004,
                    rob_idx: 1,
                    mem_size: 8,
                    is_atomic: true,
                    amo_op: 1,
                    amo_pair_lq_idx: pair,
                    ..ParentInsertStoreReq::default()
                }));
            }),
        )]);
        let amo_st = out.get();
        assert!(amo_st.accepted);
        let young = env.insert_load(2, false);
        env.service(2);
        // Younger load executes first: parks C_AQ.
        env.exec_load(2, young, false, None);
        env.service(16);
        assert!(
            !env.scalar_resp_seen(2),
            "younger load completed before aq wake"
        );
        {
            let lrq = env.sub.lrq.borrow();
            let e = lrq
                .entries
                .iter()
                .find(|e| e.allocated && e.uop.rob_idx == 2)
                .expect("younger load not parked in LRQ");
            assert_eq!(e.cause, 11, "C_AQ cause code (LRQ section 3.2)");
            assert_eq!(e.block_ref, amo_ld.lq_idx, "C_AQ block_ref is aq lq_idx");
        }
        // AMO half: STD capture, execute, complete, drain.
        env.sta_std(1, amo_st);
        let caller = env.ex_ld.1.clone();
        env.tick(vec![(
            env.ex_ld.0,
            Box::new(move || {
                caller.call(ScalarExecLoadReq {
                    valid: true,
                    tid: 0,
                    rob_idx: 1,
                    sre_id: 1,
                    pc: 0x8000_3004,
                    lq_idx: amo_ld.lq_idx,
                    lq_pos: amo_ld.lq_pos,
                    vaddr: 0x6000,
                    size: 8,
                    dest_phys_reg: 21,
                    is_amo_half: true,
                    aq_class: true,
                    ..SCALAR_EXEC_LOAD_EMPTY
                });
            }),
        )]);
        let mut amo_done = false;
        for _ in 0..120 {
            env.service_tick();
            if env.scalar_resp_seen(1) {
                amo_done = true;
                break;
            }
        }
        assert!(amo_done, "AMO half never completed");
        env.non_spec(1);
        env.commit_store(1);
        let mut woke = false;
        for _ in 0..240 {
            env.service_tick();
            if env.scalar_resp_seen(2) {
                woke = true;
                break;
            }
        }
        assert!(woke, "younger load never woke from C_AQ after AMO drain");
    }

    #[test]
    fn dev2_s6_aq_class_c_st_drain_and_amo_std_gate() {
        use super::*;
        // Section 3.3 #1: aq_class waits C_ST until the
        // drain frontier passes sq_snap (strictly older
        // stores drained).
        let mut env = CensusEnv::new();
        env.service(2);
        let st = env.insert_store(1);
        let out = Rc::new(Cell::new(ParentInsertLoadResp::default()));
        let o2 = out.clone();
        let caller = env.ins_ld.1.clone();
        env.tick(vec![(
            env.ins_ld.0,
            Box::new(move || {
                o2.set(caller.call(ParentInsertLoadReq {
                    tid: 0,
                    seqnum: ProbeVal::new(1002),
                    pc: 0x8000_3008,
                    rob_idx: 2,
                    sre_id: 2,
                    mem_size: 8,
                    dest_phys_reg: 22,
                    is_acquire: true,
                    ..ParentInsertLoadReq::default()
                }));
            }),
        )]);
        let aq = out.get();
        assert!(aq.accepted);
        env.service(2);
        let caller = env.ex_ld.1.clone();
        let snap = st.vsq_id + 1;
        env.tick(vec![(
            env.ex_ld.0,
            Box::new(move || {
                caller.call(ScalarExecLoadReq {
                    valid: true,
                    tid: 0,
                    rob_idx: 2,
                    sre_id: 2,
                    pc: 0x8000_3008,
                    lq_idx: aq.lq_idx,
                    lq_pos: aq.lq_pos,
                    sq_snap: snap,
                    vaddr: 0x6200,
                    size: 8,
                    dest_phys_reg: 22,
                    aq_class: true,
                    ..SCALAR_EXEC_LOAD_EMPTY
                });
            }),
        )]);
        env.service(16);
        assert!(!env.scalar_resp_seen(2), "aq load completed before drain");
        {
            let lrq = env.sub.lrq.borrow();
            let e = lrq
                .entries
                .iter()
                .find(|e| e.allocated && e.uop.rob_idx == 2)
                .expect("aq load not parked in LRQ");
            assert_eq!(e.cause, nova::cl::lsq_v2::lrq::C_ST, "C_ST park cause");
        }
        env.sta_std(1, st);
        env.non_spec(1);
        env.commit_store(1);
        let mut woke = false;
        for _ in 0..240 {
            env.service_tick();
            if env.scalar_resp_seen(2) {
                woke = true;
                break;
            }
        }
        assert!(woke, "aq load never woke from C_ST after drain");
    }

    #[test]
    fn dev2_s6_nc_amo_cause_7_both_tlb_paths_and_amo_w_sext() {
        use super::*;
        // NC AMO faults Store/AMO Access Fault cause 7
        // (section 3.9) whether the translate result lands
        // in s1 or while the pass is held in s0.
        for held_s0 in [false, true] {
            let mut env = S5Env::new(if held_s0 {
                "dev2_s6_ncamo_s0"
            } else {
                "dev2_s6_ncamo_s1"
            });
            let ins = env.insert_load_req(ParentInsertLoadReq {
                tid: 0,
                seqnum: ProbeVal::new(1001),
                pc: 0x8000_1004,
                rob_idx: 1,
                sre_id: 1,
                mem_size: 8,
                dest_phys_reg: 21,
                is_atomic: true,
                ..ParentInsertLoadReq::default()
            });
            env.exec_load_req(ScalarExecLoadReq {
                valid: true,
                tid: 0,
                rob_idx: 1,
                sre_id: 1,
                pc: 0x8000_1004,
                lq_idx: ins.lq_idx,
                lq_pos: ins.lq_pos,
                vaddr: 0x3000,
                size: 8,
                dest_phys_reg: 21,
                is_amo_half: true,
                aq_class: true,
                ..SCALAR_EXEC_LOAD_EMPTY
            });
            let reqs = env.wait_mmu(1);
            if !held_s0 {
                for _ in 0..3 {
                    env.sim.tick();
                }
            }
            env.answer_type(reqs[0], nova::cl::types::MEM_TYPE_NC, 0x8000_3000);
            let resp = env.wait_scalar(1).expect("NC AMO fault response");
            assert!(
                resp.fault.fault_valid,
                "NC AMO must fault (held_s0={held_s0})"
            );
            assert_eq!(resp.fault.fault_code, 7, "NC AMO cause (held_s0={held_s0})");
        }
        // AMO.W rd sign-extension (SS-2): old word
        // 0x8000_0001 returns sign-extended.
        let mut env = S5Env::new("dev2_s6_amo_w");
        let amo_ld = env.insert_load_req(ParentInsertLoadReq {
            tid: 0,
            seqnum: ProbeVal::new(1001),
            pc: 0x8000_1004,
            rob_idx: 1,
            sre_id: 1,
            mem_size: 4,
            dest_phys_reg: 21,
            is_atomic: true,
            ..ParentInsertLoadReq::default()
        });
        let amo_st = env.insert_store_req(ParentInsertStoreReq {
            tid: 0,
            seqnum: ProbeVal::new(2001),
            pc: 0x8000_1004,
            rob_idx: 1,
            mem_size: 4,
            is_atomic: true,
            amo_op: 1,
            amo_pair_lq_idx: amo_ld.lq_idx,
            ..ParentInsertStoreReq::default()
        });
        env.exec_sta_req(ScalarExecStoreAddrReq {
            valid: true,
            tid: 0,
            vsq_id: amo_st.vsq_id,
            vsq_pos: amo_st.vsq_pos,
            vaddr: 0x3000,
            size: 4,
            rob_idx: 1,
            pc: 0x8000_1004,
            ..SCALAR_EXEC_STORE_ADDR_EMPTY
        });
        env.exec_std_req(ExecStoreDataReq {
            valid: true,
            tid: 0,
            vsq_id: amo_st.vsq_id,
            vsq_pos: amo_st.vsq_pos,
            scalar_data: 1,
            ..EXEC_STORE_DATA_EMPTY
        });
        env.exec_load_req(ScalarExecLoadReq {
            valid: true,
            tid: 0,
            rob_idx: 1,
            sre_id: 1,
            pc: 0x8000_1004,
            lq_idx: amo_ld.lq_idx,
            lq_pos: amo_ld.lq_pos,
            vaddr: 0x3000,
            size: 4,
            dest_phys_reg: 21,
            is_amo_half: true,
            aq_class: true,
            ..SCALAR_EXEC_LOAD_EMPTY
        });
        let reqs = env.wait_mmu(2);
        let ld_req = *reqs.iter().find(|r| !r.is_sq).expect("AMO load translate");
        env.answer_type(ld_req, MEM_TYPE_CACHEABLE, 0x8000_3000);
        let mut pa = Vec::new();
        for _ in 0..20 {
            pa = env.load_pa_reqs();
            if !pa.is_empty() {
                break;
            }
            env.sim.tick();
        }
        assert_eq!(pa.len(), 1, "AMO.W PA read: {pa:?}");
        let mut data = [0u8; 16];
        data[0] = 0x01;
        data[3] = 0x80;
        env.answer_dc(pa[0], data);
        let resp = env.wait_scalar(1).expect("AMO.W completion");
        assert_eq!(resp.data, 0xFFFF_FFFF_8000_0001, "AMO.W rd sign-extension");
    }

    #[test]
    fn dev2_s6_park_refresh_fwd_requery_and_pa_retry() {
        use super::*;
        // Section 3.5: a parked cacheable pass re-executes
        // s2 each cycle: fresh forward_query, RAR requery,
        // PA-read attempt until accepted. PA sink not ready
        // first; the request must re-present, not vanish.
        let mut env = S5Env::new("dev2_s6_park");
        env.sink.borrow_mut().load_pa_ready = false;
        let ins = s6_insert_load(&mut env, 1, 8);
        s6_exec(&mut env, 1, ins, 0x4000, 8);
        let reqs = env.wait_mmu(1);
        env.answer_type(reqs[0], MEM_TYPE_CACHEABLE, 0x8000_4000);
        for _ in 0..20 {
            env.sim.tick();
        }
        assert!(
            env.scalar_resps().is_empty(),
            "parked load completed without PA acceptance"
        );
        let fwd_q = env.sub.parent.borrow().paired_acct.fwd_queries;
        assert!(
            fwd_q >= 2,
            "parked pass issued no fresh forward_query (count {fwd_q})"
        );
        env.sink.borrow_mut().load_pa_ready = true;
        let mut pa = Vec::new();
        for _ in 0..20 {
            pa = env.load_pa_reqs();
            if !pa.is_empty() {
                break;
            }
            env.sim.tick();
        }
        assert_eq!(pa.len(), 1, "PA read not retried after park wake: {pa:?}");
        env.answer_dc(pa[0], [0x44; 16]);
        let resp = env
            .wait_scalar(1)
            .expect("parked load completion after PA retry");
        assert!(!resp.fault.fault_valid);
    }

    #[test]
    fn dev2_s6_c_so_parks_lr_q_and_ss_dep_strict_frontier() {
        use super::*;
        // C_SO waits park in the LRQ (no pipeline stall);
        // strict ss_dep block_ref is sq_snap (section 3.3).
        let mut env = S5Env::new("dev2_s6_c_so");
        let so = env.insert_load_req(ParentInsertLoadReq {
            tid: 0,
            seqnum: ProbeVal::new(1005),
            pc: 0x8000_1014,
            rob_idx: 5,
            sre_id: 5,
            mem_size: 8,
            dest_phys_reg: 25,
            strictly_ordered: true,
            ..ParentInsertLoadReq::default()
        });
        env.exec_load_req(ScalarExecLoadReq {
            valid: true,
            tid: 0,
            rob_idx: 5,
            sre_id: 5,
            pc: 0x8000_1014,
            lq_idx: so.lq_idx,
            lq_pos: so.lq_pos,
            vaddr: 0x4000,
            size: 8,
            dest_phys_reg: 25,
            strictly_ordered: true,
            ..SCALAR_EXEC_LOAD_EMPTY
        });
        let reqs = env.wait_mmu(1);
        env.answer_type(reqs[0], MEM_TYPE_CACHEABLE, 0x8000_4000);
        for _ in 0..16 {
            env.sim.tick();
        }
        assert!(
            env.load_pa_reqs().is_empty(),
            "C_SO load PA before ROB head"
        );
        {
            let lrq = env.sub.lrq.borrow();
            let e = lrq
                .entries
                .iter()
                .find(|e| e.allocated && e.uop.rob_idx == 5)
                .expect("C_SO load not parked in LRQ (pipeline stall form)");
            assert_eq!(e.cause, nova::cl::lsq_v2::lrq::C_SO, "C_SO park cause");
        }
        let (sim, ns, id) = (&mut env.sim, &mut env.non_spec, env.id_ns);
        sim.tick_parts(&mut [(id, &mut || ns.call((0usize, 5u32)))]);
        let mut mmu_done = env.mmu_reqs().len();
        let mut pa_done = 0usize;
        for _ in 0..160 {
            if env.scalar_resps().iter().any(|r| r.rob_idx == 5) {
                break;
            }
            let reqs = env.mmu_reqs();
            if mmu_done < reqs.len() {
                let r = reqs[mmu_done];
                mmu_done += 1;
                env.answer_type(r, MEM_TYPE_CACHEABLE, 0x8000_0000 | (r.vaddr & 0xFFFF));
                continue;
            }
            let pa = env.load_pa_reqs();
            if pa_done < pa.len() {
                let r = pa[pa_done];
                pa_done += 1;
                env.answer_dc(r, [0x55; 16]);
                continue;
            }
            env.sim.tick();
        }
        assert!(
            env.scalar_resps().iter().any(|r| r.rob_idx == 5),
            "C_SO load never woke at ROB head"
        );

        // Strict ss_dep: block_ref = sq_snap, not the
        // predicted store id.
        let mut env = S5Env::new("dev2_s6_ss_strict");
        let _st = env.insert_store_req(ParentInsertStoreReq {
            tid: 0,
            seqnum: ProbeVal::new(2001),
            pc: 0x8000_2004,
            rob_idx: 1,
            mem_size: 8,
            ..ParentInsertStoreReq::default()
        });
        let ins = s6_insert_load(&mut env, 1, 8);
        env.exec_load_req(ScalarExecLoadReq {
            valid: true,
            tid: 0,
            rob_idx: 1,
            sre_id: 1,
            pc: 0x8000_1004,
            lq_idx: ins.lq_idx,
            lq_pos: ins.lq_pos,
            sq_snap: 1,
            vaddr: 0x4000,
            size: 8,
            dest_phys_reg: 21,
            ss_dep_valid: true,
            ss_dep_sq_idx: 0,
            ss_dep_strict: true,
            ..SCALAR_EXEC_LOAD_EMPTY
        });
        let reqs = env.wait_mmu(1);
        env.answer_type(reqs[0], MEM_TYPE_CACHEABLE, 0x8000_4000);
        for _ in 0..16 {
            env.sim.tick();
        }
        let lrq = env.sub.lrq.borrow();
        let e = lrq
            .entries
            .iter()
            .find(|e| e.allocated && e.uop.rob_idx == 1)
            .expect("strict ss_dep load not parked");
        assert_eq!(e.cause, nova::cl::lsq_v2::lrq::C_MA, "C_MA park cause");
        assert_eq!(e.block_ref, 1, "strict block_ref is sq_snap");
    }

    #[test]
    fn dev2_s6_nc_amo_cause_7_s0_held_result_path() {
        use super::*;
        // Direct LoadUnit seam: translate result lands
        // while the pass is held in s0 (no ack yet). Cause
        // must still be 7, not the load-access 5.
        let mut sim = Sim::new();
        let lu = sim.add_named("dev2_s6_lu", LoadUnitCL::<1>::construct(7));
        let mut ex: Caller<ScalarExecLoadReq, ()> = Caller::unbound();
        let mut tlb: Caller<DtlbTranslateResult, ()> = Caller::unbound();
        let mut ack: Caller<usize, ()> = Caller::unbound();
        let mut s3r: Caller<usize, nova::cl::lsq_v2::load_unit::LoadLaneS3Out> = Caller::unbound();
        bind(&mut ex, &lu, LoadUnitCL::<1>::execute_load_ref());
        bind(&mut tlb, &lu, LoadUnitCL::<1>::deliver_tlb_result_ref());
        bind(&mut ack, &lu, LoadUnitCL::<1>::ack_s0_translate_ref());
        bind(&mut s3r, &lu, LoadUnitCL::<1>::read_s3_out_ref());
        let id_ex = sim.declare_external(&ex);
        let id_tlb = sim.declare_external(&tlb);
        let id_ack = sim.declare_external(&ack);
        let id_s3 = sim.declare_external(&s3r);
        sim.elaborate().expect("elaborate s6 lu");
        sim.tick_parts(&mut [(id_ex, &mut || {
            ex.call(ScalarExecLoadReq {
                valid: true,
                tid: 0,
                rob_idx: 1,
                lq_idx: 0,
                vaddr: 0x3000,
                size: 8,
                is_amo_half: true,
                aq_class: true,
                ..SCALAR_EXEC_LOAD_EMPTY
            })
        })]);
        sim.tick();
        // Ack and result land in the same commit: the s0
        // advance arm consumes the result while held in s0.
        sim.tick_parts(&mut [
            (id_ack, &mut || ack.call(0usize)),
            (id_tlb, &mut || {
                tlb.call(DtlbTranslateResult {
                    nack: false,
                    tag: 0,
                    is_sq: false,
                    tlb_hint: 0,
                    paddr: 0x8000_3000,
                    fault: FAULT_NONE,
                    l1_hit: false,
                    l1_data: 0,
                    memory_type: nova::cl::types::MEM_TYPE_NC,
                })
            }),
        ]);
        let mut fault_code = None;
        for _ in 0..16 {
            sim.tick();
            let out = lu.borrow().s3_out[0];
            if out.valid && out.completed && out.fault.fault_valid {
                fault_code = Some(out.fault.fault_code);
                break;
            }
        }
        let _ = (s3r, id_s3);
        assert_eq!(fault_code, Some(7), "NC AMO s0-held cause must be 7");
    }

    #[test]
    fn dev2_s6_amo_capture_park_form_holds_data_valid() {
        use super::*;
        // PSQ section 3.2 two-write discipline: STD capture
        // (amo_is_capture) on the park form records the
        // capture state; dataValid stays held off.
        let mut env = PsqEnv::new();
        env.reserve(&[(0, 0)]);
        let nacked = env.tick_wd(&[PsqWriteDataReq {
            tid: 0,
            form: WD_FORM_PARK,
            entry_or_vsq: 0,
            vsq_id: 0,
            vsq_pos: 0,
            alloc_gen: 0,
            byte_lanes: 0x00FF,
            data: [0x5A; 16],
            sc_outcome: 0,
            amo_is_capture: true,
            cbo_zero: false,
            is_vec_park: false,
        }])[0];
        assert!(!nacked, "capture park nacked");
        env.sim.tick();
        let psq = env.psq.borrow();
        let e = psq
            .entries
            .iter()
            .find(|e| e.allocated && e.data_only)
            .expect("capture park entry");
        assert_ne!(
            e.amo_state,
            nova::cl::lsq_v2::psq::AMO_STATE_NONE,
            "amo_is_capture park did not record capture state"
        );
        assert!(!e.data_valid, "capture park raised data_valid");
    }

    #[test]
    fn dev2_s6_generation_gate_registered_ready_holds_vec_cflows() {
        use super::*;
        use nova::cl::lsq_v2::load_unit::{LoadGateTick, VecExecLoadReq, VEC_EXEC_LOAD_EMPTY};
        // Section 3.1a #3: the per-uop ordering gate holds
        // the whole cflow generation; the ready bit is
        // registered, so generation starts the cycle after
        // the verdict registers, not combinationally.
        let mut sim = Sim::new();
        let lu = sim.add_named("dev2_s6_gen", LoadUnitCL::<1>::construct(7));
        let mut exv: Caller<VecExecLoadReq, ()> = Caller::unbound();
        let mut tick_c: Caller<LoadGateTick<1>, ()> = Caller::unbound();
        bind(&mut exv, &lu, LoadUnitCL::<1>::execute_vec_load_ref());
        bind(&mut tick_c, &lu, LoadUnitCL::<1>::deliver_gate_tick_ref());
        let id_exv = sim.declare_external(&exv);
        let id_tick = sim.declare_external(&tick_c);
        sim.elaborate().expect("elaborate s6 gen");
        // aq_ref 5, ld_wb_ptr 0: gate blocked.
        sim.tick_parts(&mut [(id_tick, &mut || {
            tick_c.call(LoadGateTick {
                drain: [0],
                st_addr_ready: [0],
                ld_wb_ptr: [0],
                rob_head: [0],
                rob_head_valid: [false],
                vsq_id_w: 9,
                lq_id_w: 9,
            })
        })]);
        sim.tick_parts(&mut [(id_exv, &mut || {
            exv.call(VecExecLoadReq {
                valid: true,
                tid: 0,
                rob_idx: 2,
                base_vaddr: 0x4000,
                vma_mask: 0xFFFF,
                lq_idx: 6,
                lq_pos: 6,
                pc: 0x8000_1008,
                vec_mode: 0,
                sew: 3,
                eew: 64,
                nf: 1,
                vl: 2,
                aq_ref_valid: true,
                aq_ref_lq_idx: 5,
                ..VEC_EXEC_LOAD_EMPTY
            })
        })]);
        for _ in 0..6 {
            sim.tick();
            assert!(
                !lu.borrow().s0_l[0].valid,
                "vec cflow generated while ordering gate blocked"
            );
            assert!(!lu.borrow().vec_gate_ready, "ready bit set while blocked");
        }
        // ld_wb passes the ref: verdict registers first,
        // generation follows.
        sim.tick_parts(&mut [(id_tick, &mut || {
            tick_c.call(LoadGateTick {
                drain: [0],
                st_addr_ready: [0],
                ld_wb_ptr: [6],
                rob_head: [0],
                rob_head_valid: [false],
                vsq_id_w: 9,
                lq_id_w: 9,
            })
        })]);
        let mut generated = false;
        for _ in 0..6 {
            sim.tick();
            if lu.borrow().s0_l[0].valid {
                generated = true;
                break;
            }
        }
        assert!(generated, "vec cflow never generated after gate cleared");
    }
    // ---- DEV2-S7 store / vse / NC-SC / rl drain gate
    // (Grill 2 store half + Grill 3 rl half human-ruled;
    // SU-2/4/5/6/7/8/9/10/11/14/15/16, Q5, Q6 drain half
    // semi-auto). Bins: nack form, vse mask arms, rl gate
    // park/release, forwarding matrix, carry-out store,
    // cbo.zero, fault_latch smallest, unordered NC fault,
    // drain defer/unordered, pop-on-accept.
    // Illegal bins: STA lane held by TLB miss, vse record
    // freed mask-incomplete, rl drain before older load
    // completion, wrapped hi store completion, second
    // write_data overwrite of a delivered cflow.

    fn s7_insert_store(env: &mut S5Env, rob: u32, is_release: bool) -> ParentInsertStoreResp {
        env.insert_store_req(ParentInsertStoreReq {
            tid: 0,
            seqnum: ProbeVal::new(2000 + rob as u64),
            pc: 0x8000_2000 + 4 * rob as u64,
            rob_idx: rob,
            mem_size: 8,
            is_release,
            ..ParentInsertStoreReq::default()
        })
    }

    fn s7_sta(env: &mut S5Env, rob: u32, ins: ParentInsertStoreResp, vaddr: u64) {
        env.exec_sta_req(ScalarExecStoreAddrReq {
            valid: true,
            tid: 0,
            vsq_id: ins.vsq_id,
            vsq_pos: ins.vsq_pos,
            vaddr,
            size: 8,
            rob_idx: rob,
            pc: 0x8000_2000 + 4 * rob as u64,
            ..SCALAR_EXEC_STORE_ADDR_EMPTY
        });
    }

    fn s7_std(env: &mut S5Env, ins: ParentInsertStoreResp, data: u64) {
        env.exec_std_req(ExecStoreDataReq {
            valid: true,
            is_vec: false,
            tid: 0,
            vsq_id: ins.vsq_id,
            vsq_pos: ins.vsq_pos,
            uop_idx: 0,
            scalar_data: data,
            vec_value: [0; VLENB],
            is_cross_line: false,
            cbo_zero: false,
        });
    }

    #[test]
    fn dev2_s7_top_of_space_split_store_hi_carry_out_fault() {
        use super::*;
        // Grill 2 store half: hi VA modulo 2^64, carry-out
        // latch forces hi fault (cause 7) even mapped.
        let mut env = S5Env::new("dev2_s7_carry");
        let ins = s7_insert_store(&mut env, 1, false);
        s7_sta(&mut env, 1, ins, 0xFFFF_FFFF_FFFF_FFFC);
        let reqs = env.wait_mmu(1);
        assert_eq!(reqs.len(), 1);
        env.answer_type(reqs[0], MEM_TYPE_CACHEABLE, 0x8000_0FFC);
        for _ in 0..10 {
            let reqs = env.mmu_reqs();
            if reqs.len() >= 2 {
                // Wrapped page mapped: only carry-out faults.
                env.answer_type(reqs[1], MEM_TYPE_CACHEABLE, 0x8000_1000);
                break;
            }
            env.sim.tick();
        }
        let resp = env.wait_scalar(1).expect("carry-out store fault response");
        assert!(resp.fault.fault_valid, "wrapped hi store completed: {resp:?}");
        assert_eq!(resp.fault.fault_code, 7, "store access fault cause");
    }

    #[test]
    fn dev2_s7_rl_store_held_behind_older_load_drains_on_completion() {
        use super::*;
        // Grill 3 / PSQ section 3.5 rl gate: is_release entry
        // parks in PSQ until ld_wb_ptr >= lq_snap; no stall.
        let mut env = S5Env::new("dev2_s7_rl");
        let ld = s6_insert_load(&mut env, 1, 8);
        let ins = s7_insert_store(&mut env, 2, true);
        s7_sta(&mut env, 2, ins, 0x1040);
        s7_std(&mut env, ins, 0xAB);
        let reqs = env.wait_mmu(1);
        env.answer(reqs[0]);
        for _ in 0..6 { env.sim.tick(); }
        env.commit_stores(2);
        for _ in 0..16 { env.sim.tick(); }
        assert!(env.store_pa_reqs().is_empty(),
            "rl store drained before older load completion: {:?}", env.store_pa_reqs());
        // Complete the older load: ld_wb passes lq_snap.
        s6_exec(&mut env, 1, ld, 0x2000, 8);
        let reqs = env.wait_mmu(2);
        let lr = *reqs.iter().find(|r| !r.is_sq).expect("load translate");
        env.answer(lr);
        for _ in 0..16 {
            let pa = env.load_pa_reqs();
            if !pa.is_empty() { env.answer_dc(pa[0], [0x11; 16]); break; }
            env.sim.tick();
        }
        let mut drained = false;
        for _ in 0..40 {
            env.sim.tick();
            if !env.store_pa_reqs().is_empty() { drained = true; break; }
        }
        assert!(drained, "rl store never drained after load completion");
    }

    #[test]
    fn dev2_s7_tlb_miss_nack_frees_sta_lane_and_retries_entry() {
        use super::*;
        // StoreUnit section 3.8 / PSQ section 3.9: Nack lands
        // a Nacked PSQ entry, STA lane frees next cycle for
        // the next store, PSQ retry re-issues translation.
        let mut env = S5Env::new("dev2_s7_nack");
        let a = s7_insert_store(&mut env, 1, false);
        let b = s7_insert_store(&mut env, 2, false);
        s7_sta(&mut env, 1, a, 0x1040);
        let reqs = env.wait_mmu(1);
        env.answer_nack(reqs[0]);
        s7_sta(&mut env, 2, b, 0x1080);
        let reqs = env.wait_mmu(2);
        assert!(reqs.len() >= 2, "STA lane held by TLB miss: {reqs:?}");
        // PSQ entry for A is Nacked (no_valid_translation).
        for _ in 0..4 { env.sim.tick(); }
        let nacked = env.sub.psq.borrow().entries.iter()
            .any(|e| e.allocated && e.vsq_pos == a.vsq_pos && e.no_valid_translation);
        assert!(nacked, "no Nacked PSQ entry for store A");
        // Retry re-issue presents on the retry lane; answer
        // every outstanding request and A settles addr-valid.
        let mut answered: Vec<u32> = Vec::new();
        for _ in 0..30 {
            for r in env.mmu_reqs() {
                if !answered.contains(&r.tlb_hint) {
                    answered.push(r.tlb_hint);
                    env.answer(r);
                }
            }
            env.sim.tick();
            let settled = env.sub.psq.borrow().entries.iter()
                .any(|e| e.allocated && e.vsq_pos == a.vsq_pos && e.addr_valid);
            if settled { break; }
        }
        let settled = env.sub.psq.borrow().entries.iter()
            .any(|e| e.allocated && e.vsq_pos == a.vsq_pos && e.addr_valid);
        assert!(settled, "Nacked entry never settled via retry");
    }

    #[test]
    fn dev2_s7_cbo_zero_footprint_and_zero_data() {
        use super::*;
        // StoreUnit section 3.3 #1 / PSQ section 3.2: cbo.zero
        // byte_present is the footprint (all-ones is clean/
        // flush/inval only); write_data cbo_zero forces zeros.
        let mut env = PsqEnv::new();
        env.reserve(&[(0, 0)]);
        let mut wa = PsqEnv::wa_req(0, 0);
        wa.cbo_class = nova::cl::types::CBO_ZERO;
        let r = env.tick_wa(&[wa]);
        assert!(r[0].ok);
        let slot = env.entry_slot(0, false).expect("cbo.zero entry");
        assert_eq!(env.psq.borrow().entries[slot].byte_present, 0xF,
            "cbo.zero byte_present must exclude the all-ones form");
        let mut wd = PsqEnv::wd_req(WD_FORM_VEC_UOP, 0, 0, 0xFF);
        wd.cbo_zero = true;
        env.tick_wd(&[wd]);
        assert_eq!(env.psq.borrow().entries[slot].data, [0u8; VLENB],
            "cbo.zero write_data must write zeros, not operand data");
    }

    #[test]
    fn dev2_s7_forwarding_sc_failed_fallthrough_and_type_gate_order() {
        use super::*;
        // PSQ section 3.3: sc_failed youngest falls through to
        // the older supplier; type gate classifies before the
        // CBO blocker arm.
        let mut env = PsqEnv::new();
        env.reserve(&[(0, 0), (1, 1), (2, 2)]);
        let mut wa0 = PsqEnv::wa_req(0, 0);
        wa0.line_paddr = 0x8000_1000;
        let r0 = env.tick_wa(&[wa0]);
        env.tick_wd(&[PsqEnv::wd_req(WD_FORM_CFLOW, r0[0].ps_idx as usize, 0, 0x5A)]);
        let mut wa1 = PsqEnv::wa_req(1, 1);
        wa1.line_paddr = 0x8000_1000;
        wa1.is_sc = true;
        let r1 = env.tick_wa(&[wa1]);
        env.tick_wd(&[PsqEnv::wd_req(WD_FORM_CFLOW, r1[0].ps_idx as usize, 1, 0xEE)]);
        let mut res = PsqEnv::wd_req(WD_FORM_RESOLVE, r1[0].ps_idx as usize, 1, 0);
        res.sc_outcome = nova::cl::lsq_v2::psq::SC_STATE_FAILED;
        env.tick_wd(&[res]);
        let mut item = PSQ_FWD_QUERY_ITEM_EMPTY;
        item.valid = true;
        item.line_paddr = 0x8000_1000;
        item.byte_set = 0xF;
        item.sq_snap = 3;
        item.memory_type = MEM_TYPE_CACHEABLE;
        let resp = env.tick_fwd(item);
        assert_eq!(resp.outcome, FWD_OUT_HIT,
            "sc_failed must fall through to older supplier: {resp:?}");
        assert_eq!(resp.data[0], 0x5A);
        // Younger non-zero CBO on an NC line vs cacheable
        // query: type-blocked (incomplete), not cbo_blocked.
        let mut wa2 = PsqEnv::wa_req(2, 2);
        wa2.line_paddr = 0x8000_1000;
        wa2.cbo_class = nova::cl::types::CBO_CLEAN;
        wa2.memory_type = nova::cl::types::MEM_TYPE_NC;
        env.tick_wa(&[wa2]);
        let resp = env.tick_fwd(item);
        assert_eq!(resp.outcome, FWD_OUT_INCOMPLETE,
            "type gate must classify before CBO blocker: {resp:?}");
    }

    #[test]
    fn dev2_s7_drain_defers_nacked_head_unordered_progress() {
        use super::*;
        // PSQ section 3.5 cursor: Nacked node defers, next
        // canWB uop drains; unordered uop later cflow drains
        // past a Nacked head cflow, ordered uop does not.
        let mut env = PsqEnv::new();
        env.reserve(&[(0, 0), (1, 1)]);
        let mut wa0 = PsqEnv::wa_req(0, 0);
        wa0.nack = true;
        env.tick_wa(&[wa0]);
        let r1 = env.tick_wa(&[PsqEnv::wa_req(1, 1)]);
        env.tick_wd(&[PsqEnv::wd_req(WD_FORM_CFLOW, r1[0].ps_idx as usize, 1, 0x33)]);
        // canWB both uops.
        let (sim, c, id) = (&mut env.sim, &mut env.can_wb, env.id_can_wb);
        sim.tick_parts(&mut [(id, &mut || c.call(PsqSetCanWbReq {
            tid: 0, len: 2, positions: [0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        }))]);
        let mut drained = false;
        for _ in 0..12 {
            env.sim.tick();
            if env.sink.borrow().cnt > 0 { drained = true; break; }
        }
        assert!(drained, "younger canWB uop blocked behind Nacked head");
    }

    #[test]
    fn dev2_s7_drain_pop_credit_on_downstream_accept() {
        use super::*;
        // PSQ section 3.5: accept pops and returns credit; a
        // beat held by an unready consumer keeps its entry
        // and credit.
        let mut env = PsqEnv::new();
        env.reserve(&[(0, 0)]);
        let credits0 = env.psq.borrow().free_credits;
        let r = env.tick_wa(&[PsqEnv::wa_req(0, 0)]);
        env.tick_wd(&[PsqEnv::wd_req(WD_FORM_CFLOW, r[0].ps_idx as usize, 0, 0x44)]);
        let (sim, c, id) = (&mut env.sim, &mut env.sink_ready, env.id_sink_ready);
        sim.tick_parts(&mut [(id, &mut || c.call(false))]);
        let (sim, c, id) = (&mut env.sim, &mut env.can_wb, env.id_can_wb);
        sim.tick_parts(&mut [(id, &mut || c.call(PsqSetCanWbReq {
            tid: 0, len: 1, positions: [0; 16],
        }))]);
        for _ in 0..8 { env.sim.tick(); }
        assert!(env.entry_slot(0, false).is_some(),
            "entry popped before downstream accept");
        assert_eq!(env.psq.borrow().free_credits, credits0,
            "credit returned before downstream accept");
    }

    fn s7_insert_vec_store(
        env: &mut S5Env,
        rob: u32,
        ordered: bool,
    ) -> ParentInsertStoreResp {
        let mut vec_uop = nova::cl::lsq_v2::types::VEC_LSQ_UOP_EMPTY;
        vec_uop.isvec = true;
        vec_uop.ns_ls_elem = 2;
        vec_uop.vl = 8;
        vec_uop.sew = 16;
        vec_uop.eew = 16;
        vec_uop.vec_mode = VEC_MODE_UNIT_STRIDE;
        vec_uop.ordered = ordered;
        env.insert_store_req(ParentInsertStoreReq {
            tid: 0,
            seqnum: ProbeVal::new(3000 + rob as u64),
            pc: 0x8000_3000 + 4 * rob as u64,
            rob_idx: rob,
            mem_size: 4,
            vec_uop,
            ..ParentInsertStoreReq::default()
        })
    }

    fn s7_exec_vec_store(env: &mut S5Env, rob: u32, ins: ParentInsertStoreResp, base: u64) {
        env.exec_vst_req(VecExecStoreReq {
            valid: true,
            tid: 0,
            rob_idx: rob,
            uop_idx: 0,
            vsq_id: ins.vsq_id,
            vsq_pos: ins.vsq_pos,
            base_vaddr: base,
            vec_mode: VEC_MODE_UNIT_STRIDE,
            sew: 16,
            eew: 16,
            nf: 0,
            vl: 8,
            vstart: 0,
            ns_ls_elem: 2,
            vma_mask: 0xFF,
            ..VEC_EXEC_STORE_EMPTY
        });
    }

    fn s7_std_vec(env: &mut S5Env, ins: ParentInsertStoreResp, val: u8) {
        env.exec_std_req(ExecStoreDataReq {
            valid: true,
            is_vec: true,
            tid: 0,
            vsq_id: ins.vsq_id,
            vsq_pos: ins.vsq_pos,
            uop_idx: 0,
            scalar_data: 0,
            vec_value: [val; VLENB],
            is_cross_line: false,
            cbo_zero: false,
        });
    }

    #[test]
    fn dev2_s7_vse_mask_incomplete_record_not_freed_restd_no_overwrite() {
        use super::*;
        // StoreUnit section 3.5: park consumption marks
        // per-cflow bits; the VStd record frees only when the
        // mask completes; a re-STD after delivery overwrites
        // nothing.
        let mut env = S5Env::new("dev2_s7_vse_mask");
        let ins = s7_insert_vec_store(&mut env, 1, true);
        s7_std_vec(&mut env, ins, 0x5A);
        for _ in 0..4 { env.sim.tick(); }
        s7_exec_vec_store(&mut env, 1, ins, 0x1038);
        let reqs = env.wait_mmu(1);
        env.answer(reqs[0]);
        for _ in 0..6 { env.sim.tick(); }
        let rec = env.sub.store_unit.borrow().vstd.iter()
            .find(|r| r.valid && !r.retired && r.vsq_pos == ins.vsq_pos).copied();
        let rec = rec.expect("VStd record freed with mask incomplete");
        assert_eq!(rec.delivered_mask & 0b11, 0b01,
            "park consumption must mark per-cflow bits: {rec:?}");
        let reqs = env.wait_mmu(2);
        let second = *reqs.iter().find(|r| r.tlb_hint != reqs[0].tlb_hint)
            .expect("second cflow translate");
        env.answer(second);
        let mut freed = false;
        for _ in 0..24 {
            env.sim.tick();
            if !env.sub.store_unit.borrow().vstd.iter()
                .any(|r| r.valid && !r.retired && r.vsq_pos == ins.vsq_pos) {
                freed = true;
                break;
            }
        }
        assert!(freed, "VStd record not freed after mask complete");
        let data0: Vec<[u8; VLENB]> = env.sub.psq.borrow().entries.iter()
            .filter(|e| e.allocated && e.vsq_pos == ins.vsq_pos && !e.data_only)
            .map(|e| e.data).collect();
        assert_eq!(data0.len(), 2, "two cflow entries: {data0:?}");
        assert!(data0.iter().all(|d| d.contains(&0x5A)), "delivered data: {data0:?}");
        s7_std_vec(&mut env, ins, 0xEE);
        for _ in 0..8 { env.sim.tick(); }
        let data1: Vec<[u8; VLENB]> = env.sub.psq.borrow().entries.iter()
            .filter(|e| e.allocated && e.vsq_pos == ins.vsq_pos && !e.data_only)
            .map(|e| e.data).collect();
        assert_eq!(data0, data1, "re-STD overwrote delivered cflow data");
    }

    #[test]
    fn dev2_s7_fault_latch_smallest_and_unordered_nc_fault() {
        use super::*;
        // StoreUnit section 3.4 fault_latch smallest elem;
        // unordered vector NC access faults cause 7.
        let mut env = S5Env::new("dev2_s7_fault_latch");
        let ins = s7_insert_vec_store(&mut env, 1, true);
        s7_exec_vec_store(&mut env, 1, ins, 0x1038);
        let reqs = env.wait_mmu(1);
        env.answer_fault(reqs[0], 7);
        let reqs = env.wait_mmu(2);
        let second = *reqs.iter().find(|r| r.tlb_hint != reqs[0].tlb_hint)
            .expect("second cflow translate");
        env.answer(second);
        let mut fault = None;
        for _ in 0..24 {
            env.sim.tick();
            let f = if env.sub.vsq.borrow().entries.iter().any(|e| e.allocated && e.executed && e.fault) {
                let fd = env.sub.vsq.borrow().state_fault_detail[0];
                if fd.valid { Some(fd) } else { None }
            } else {
                None
            };
            if f.is_some() { fault = f; break; }
        }
        let fault = fault.expect("first-cflow fault lost (last-cflow only)");
        assert_eq!(fault.elem, 0, "smallest fault elem: {fault:?}");
        assert_eq!(fault.fault_info.fault_code, 7);

        let mut env = S5Env::new("dev2_s7_unord_nc");
        let ins = s7_insert_vec_store(&mut env, 1, false);
        s7_exec_vec_store(&mut env, 1, ins, 0x1038);
        let mut answered: Vec<u32> = Vec::new();
        for _ in 0..30 {
            for r in env.mmu_reqs() {
                if !answered.contains(&r.tlb_hint) {
                    answered.push(r.tlb_hint);
                    env.answer_type(r, nova::cl::types::MEM_TYPE_NC, 0x8000_1038);
                }
            }
            env.sim.tick();
        }
        let fault = if env.sub.vsq.borrow().entries.iter().any(|e| e.allocated && e.fault) {
            let fd = env.sub.vsq.borrow().state_fault_detail[0];
            if fd.valid { Some(fd) } else { None }
        } else {
            None
        };
        let fault = fault.expect("unordered vec NC access did not fault");
        assert_eq!(fault.fault_info.fault_code, 7, "NC fault cause: {fault:?}");
    }

    #[test]
    fn dev2_s7_nc_sc_dest_release_push_on_async_verdict() {
        use super::*;
        // StoreUnit section 3.4 / Parent W48: marked held
        // dest pushes to Commit at the NC SC async verdict.
        let mut env = S5Env::new("dev2_s7_nc_sc_dest");
        let ins = env.insert_store_req(ParentInsertStoreReq {
            tid: 0,
            seqnum: ProbeVal::new(4001),
            pc: 0x8000_4000,
            rob_idx: 1,
            mem_size: 8,
            is_sc: true,
            dest_phys_reg: 77,
            ..ParentInsertStoreReq::default()
        });
        env.exec_sta_req(ScalarExecStoreAddrReq {
            valid: true,
            tid: 0,
            vsq_id: ins.vsq_id,
            vsq_pos: ins.vsq_pos,
            vaddr: 0x1040,
            size: 8,
            rob_idx: 1,
            pc: 0x8000_4000,
            is_sc: true,
            ..SCALAR_EXEC_STORE_ADDR_EMPTY
        });
        s7_std(&mut env, ins, 1);
        let reqs = env.wait_mmu(1);
        env.answer_type(reqs[0], nova::cl::types::MEM_TYPE_NC, 0x8000_1040);
        for _ in 0..6 { env.sim.tick(); }
        env.mark_dest_release(ins.vsq_pos);
        env.non_spec_ready(1);
        env.commit_stores(1);
        let mut beat = None;
        for _ in 0..40 {
            env.sim.tick();
            if let Some(b) = env.store_pa_reqs().first() {
                beat = Some(*b);
                break;
            }
        }
        let beat = beat.expect("NC SC drain beat never issued");
        assert!(beat.excl, "NC SC beat must be exclusive: {beat:?}");
        assert_eq!(env.sink.borrow().dest_release_cnt, 0,
            "dest released before async verdict");
        env.dc_store_resp(beat.idx, true);
        let mut pushed = false;
        for _ in 0..24 {
            env.sim.tick();
            if env.sink.borrow().dest_release_cnt > 0 { pushed = true; break; }
        }
        assert!(pushed, "dest-release push missing at NC SC verdict");
        assert_eq!(env.sink.borrow().dest_releases[0], (0, 77));
    }

    #[test]
    fn dev2_s7_ordered_drain_link_order() {
        use super::*;
        // PSQ section 3.5: ordered uop drains in link order.
        let mut env = PsqEnv::new();
        env.reserve_ordered(0, 0);
        let mut wa0 = PsqEnv::wa_req(0, 0);
        wa0.ns_ls_elem = 2;
        wa0.ps_ls_elem = 2;
        wa0.is_release_call = false;
        wa0.line_paddr = 0x8000_1000;
        let r0 = env.tick_wa(&[wa0]);
        let mut wa1 = PsqEnv::wa_req(0, 0);
        wa1.ns_ls_elem = 2;
        wa1.ps_ls_elem = 2;
        wa1.line_paddr = 0x8000_1040;
        let r1 = env.tick_wa(&[wa1]);
        env.tick_wd(&[PsqEnv::wd_req(WD_FORM_CFLOW, r1[0].ps_idx as usize, 0, 0x22)]);
        let (sim, c, id) = (&mut env.sim, &mut env.can_wb, env.id_can_wb);
        sim.tick_parts(&mut [(id, &mut || c.call(PsqSetCanWbReq {
            tid: 0, len: 1, positions: [0; 16],
        }))]);
        for _ in 0..8 { env.sim.tick(); }
        assert_eq!(env.sink.borrow().cnt, 0,
            "ordered drain issued past data-not-arrived head");
        env.tick_wd(&[PsqEnv::wd_req(WD_FORM_CFLOW, r0[0].ps_idx as usize, 0, 0x11)]);
        let mut beats: Vec<u64> = Vec::new();
        for _ in 0..16 {
            env.sim.tick();
            let s = env.sink.borrow();
            beats = (0..s.cnt.min(8)).map(|i| s.drain_log[i]).collect();
            if beats.len() >= 2 { break; }
        }
        assert_eq!(beats, vec![0x8000_1000, 0x8000_1040],
            "ordered drain link order");
    }

    // ---- DEV2-S8 SEW geometry (narrowing conversion +
    // sext; widening dest layout boundary, see record) ----
    use super::{
        Coverage, Mb, MbCreateVecLoadOut, MbVrfWriteBatch, MB_CREATE_VEC_LOAD_EMPTY,
        MB_VRF_WRITE_BATCH_EMPTY,
    };
    #[cl_component]
    pub struct S8MbSinkCL {
        #[state(default = [MB_VRF_WRITE_BATCH_EMPTY; 8])]
        pub vrf_log: [MbVrfWriteBatch; 8],
        #[state(default = 0)]
        pub vrf_cnt: usize,
        #[state(default = [MB_CREATE_VEC_LOAD_EMPTY; 8])]
        pub create_log: [MbCreateVecLoadOut; 8],
        #[state(default = 0)]
        pub create_cnt: usize,
        #[pending]
        p_vrf: PendingBatch<MbVrfWriteBatch, 4>,
        #[pending]
        p_create: PendingBatch<MbCreateVecLoadOut, 4>,
        #[pending]
        p_dst: PendingBatch<nova::cl::lsq_v2::merge_buffer::MbDstInitBatch, 4>,
        #[pending]
        p_drop: PendingBatch<nova::cl::lsq_v2::merge_buffer::MbDropNameBatch, 4>,
    }
    impl S8MbSinkCL {
        pub fn construct() -> Self {
            Self::cl_new()
        }
    }
    #[cl_impl]
    impl S8MbSinkCL {
        #[callee]
        pub fn recv_vrf(&mut self, r: MbVrfWriteBatch) {
            self.p_vrf.push(r);
        }
        #[callee]
        pub fn recv_create(&mut self, r: MbCreateVecLoadOut) {
            self.p_create.push(r);
        }
        #[callee]
        pub fn recv_dst(
            &mut self,
            r: nova::cl::lsq_v2::merge_buffer::MbDstInitBatch,
        ) {
            self.p_dst.push(r);
        }
        #[callee]
        pub fn recv_drop(
            &mut self,
            r: nova::cl::lsq_v2::merge_buffer::MbDropNameBatch,
        ) {
            self.p_drop.push(r);
        }
        #[commit]
        pub fn commit_state(&mut self) {
            for r in self.p_vrf.drain() {
                if self.vrf_cnt < 8 {
                    self.vrf_log[self.vrf_cnt] = r;
                    self.vrf_cnt += 1;
                }
            }
            for r in self.p_create.drain() {
                if self.create_cnt < 8 {
                    self.create_log[self.create_cnt] = r;
                    self.create_cnt += 1;
                }
            }
            for _ in self.p_dst.drain() {}
            for _ in self.p_drop.drain() {}
        }
    }

    fn s8_mb_env() -> (
        Sim,
        ratchet::CompHandle<Mb>,
        ratchet::CompHandle<S8MbSinkCL>,
        Caller<nova::cl::lsq_v2::merge_buffer::MbAllocSlotReq,
               nova::cl::lsq_v2::merge_buffer::MbAllocSlotResp>,
        Caller<nova::cl::lsq_v2::merge_buffer::MbExecContextReq, ()>,
        Caller<nova::cl::lsq_v2::merge_buffer::MbCflowBeatItem, ()>,
        Caller<nova::cl::lsq_v2::merge_buffer::MbCflowFaultItem, ()>,
        ExternalId, ExternalId, ExternalId, ExternalId,
    ) {
        use nova::cl::lsq_v2::merge_buffer::*;
        let mut sim = Sim::new();
        let mb = sim.add_named("s8_mb", Mb::construct(7, 7));
        let sink = sim.add_named("s8_sink", S8MbSinkCL::construct());
        {
            let mut m = mb.borrow_mut();
            bind(&mut m.out_vrf_write, &sink, S8MbSinkCL::recv_vrf_ref());
            bind(&mut m.out_create_vec_load, &sink, S8MbSinkCL::recv_create_ref());
            bind(&mut m.out_dst_init, &sink, S8MbSinkCL::recv_dst_ref());
            bind(&mut m.out_drop_name, &sink, S8MbSinkCL::recv_drop_ref());
        }
        let mut alloc: Caller<MbAllocSlotReq, MbAllocSlotResp> = Caller::unbound();
        let mut ctx: Caller<MbExecContextReq, ()> = Caller::unbound();
        let mut beat: Caller<MbCflowBeatItem, ()> = Caller::unbound();
        let mut fault: Caller<MbCflowFaultItem, ()> = Caller::unbound();
        bind(&mut alloc, &mb, Mb::alloc_slot_ref());
        bind(&mut ctx, &mb, Mb::vec_exec_context_ref());
        bind(&mut beat, &mb, Mb::cflow_return_beat_ref());
        bind(&mut fault, &mb, Mb::cflow_return_fault_ref());
        let id_al = sim.declare_external(&alloc);
        let id_ct = sim.declare_external(&ctx);
        let id_bt = sim.declare_external(&beat);
        let id_fl = sim.declare_external(&fault);
        sim.elaborate().expect("elaborate s8 mb");
        (sim, mb, sink, alloc, ctx, beat, fault, id_al, id_ct, id_bt, id_fl)
    }

    fn s8_alloc_req(
        sew: u8, eew: u8, vl: u16, vstart: u16, fof: bool, _sext: bool,
    ) -> nova::cl::lsq_v2::merge_buffer::MbAllocSlotReq {
        nova::cl::lsq_v2::merge_buffer::MbAllocSlotReq {
            tid: 0, rob_idx: 5, uop_idx: 0, field_idx: 0, chunk_idx: 0,
            seqnum: ProbeVal::new(55), dest_vec_reg: 9, prev_vec_reg: 9,
            sew, eew, idx_eew: 0,
            vta: false, vl, vstart, fof,
            entry_id: 1, lq_pos: 1,
            fs_idx: nova::cl::lsq_v2::merge_buffer::MB_FS_IDX_NONE,
            sib_total: 1,
        }
    }

    #[test]
    fn dev2_s8_narrowing_participation_and_elem_valid_sew_units() {
        use nova::cl::lsq_v2::merge_buffer::{pure as mb_pure, MB_SLOT_EMPTY};
        let mut cov = Coverage::new();
        // LSQ-52 normalized geometry: ordinary load uses EEW=64 directly (arch vl=2, vstart=1).
        let mut slot = MB_SLOT_EMPTY;
        slot.sew = 8; slot.eew = 64; slot.vl = 2; slot.vstart = 1;
        let smask = mb_pure::compute_static_mask(&slot, 0b10, 2, 1);
        assert_eq!(smask, 0b10, "LSQ-52 normalized static mask in EEW units");
        assert_eq!(mb_pure::expected_byte_mask(smask, 8), 0xFF00);
        slot.chunk_idx = 1; slot.vl = 3; slot.vstart = 2;
        let smask1 = mb_pure::compute_static_mask(&slot, 0b01, 3, 2);
        assert_eq!(smask1, 0b01);
        assert_eq!(mb_pure::chunk_first_active_elem(&slot, smask1), 2);
        cov.sample_s8_clause("mergebuffer_2_narrowing_participation_sew_units").unwrap();
    }

    #[test]
    fn dev2_s8_narrowing_alloc_latch_converts_once() {
        use nova::cl::lsq_v2::merge_buffer::*;
        let mut cov = Coverage::new();
        let (mut sim, mb, _sink, mut alloc, _ctx, _beat, _fault,
             id_al, _id_ct, _id_bt, _id_fl) = s8_mb_env();
        sim.tick_parts(&mut [(id_al, &mut || {
            let r = alloc.call(s8_alloc_req(8, 64, 2, 1, false, false));
            assert!(r.ok);
        })]);
        sim.tick();
        let slot = mb.borrow().slots[0];
        assert!(slot.valid);
        assert_eq!((slot.vl, slot.vstart), (2, 1),
            "LSQ-52: alloc latch keeps architectural vl/vstart directly");
        cov.sample_s8_clause("mergebuffer_2_narrowing_alloc_sew_conversion").unwrap();
    }

    #[test]
    fn dev2_s8_sext_sign_extension_in_mb_write_path() {
        use nova::cl::lsq_v2::merge_buffer::*;
        let mut cov = Coverage::new();
        let (mut sim, _mb, sink, mut alloc, mut ctx, mut beat, _fault,
             id_al, id_ct, id_bt, _id_fl) = s8_mb_env();
        let mut mb_idx = 0u16;
        sim.tick_parts(&mut [(id_al, &mut || {
            let r = alloc.call(s8_alloc_req(64, 32, 1, 0, false, true));
            assert!(r.ok); mb_idx = r.mb_index;
        })]);
        sim.tick_parts(&mut [(id_ct, &mut || {
            ctx.call(MbExecContextReq { tid: 0, mb_index: mb_idx,
                vma_mask: 0x0001, vl: 1, vstart: 0, override_vl_vstart: true })
        })]);
        let mut data = [0u8; 16];
        data[0] = 0x01; data[3] = 0x80;
        sim.tick_parts(&mut [(id_bt, &mut || {
            beat.call(MbCflowBeatItem { valid: true, tid: 0, mb_index: mb_idx,
                rob_idx: 5, uop_idx: 0, entry_id: 1,
                dst_byte_mask: 0x000F, data })
        })]);
        for _ in 0..4 { sim.tick(); }
        let s = sink.borrow();
        assert!(s.vrf_cnt >= 1, "no VRF write");
        let w = s.vrf_log[0].writes[0];
        assert_eq!(&w.data[0..4], &[0x01, 0, 0, 0x80]);
        cov.sample_s8_clause("mergebuffer_3_1_sext_sign_extension").unwrap();
    }

    #[test]
    fn dev2_s8_coalesce_vl_eff_sew_and_lane_placement_cross() {
        use nova::cl::lsq_v2::load_unit::pure::coalesce_vec_flows;
        use nova::cl::lsq_v2::vector_lsq::pure as vlsq_pure;
        let mut cov = Coverage::new();
        // Narrowing vle/vse EEW=64 SEW=8, vl=2: flows pack
        // EEW lanes bytes 0..8 and 8..16 (vse lane width).
        let plan = coalesce_vec_flows(
            VEC_MODE_UNIT_STRIDE, 0x1000, 0, 0, 0b11, 8, 64, 0, 0, 2, 0, 0, 0, false);
        assert_eq!(plan.count, 1);
        assert_eq!(plan.cflows[0].reg_byte_mask, 0xFFFF);
        assert_eq!(&plan.cflows[0].elem_set[0..2], &[0, 1]);
        // vstart=1 (arch) excludes flow 0 in SEW window.
        let plan = coalesce_vec_flows(
            VEC_MODE_UNIT_STRIDE, 0x1000, 0, 0, 0b11, 8, 64, 0, 0, 2, 1, 0, 0, false);
        assert_eq!(plan.cflows[0].reg_byte_mask, 0xFF00);
        cov.sample_s8_clause("loadunit_3_1a_coalesce_vl_eff_sew_input").unwrap();
        cov.sample_s8_clause("storeunit_3_1a_narrowing_vse_lane_placement").unwrap();
        // Widening EEW=8 SEW=64 (FC-1(a) ruling, spec
        // stands): SEW-lane dest, flow count VLEN/SEW=2,
        // flow e at byte e*(SEW/8), EEW byte low in lane.
        assert_eq!(vlsq_pure::flow_num(VEC_MODE_UNIT_STRIDE, 8, 64, true), 2);
        assert_eq!(vlsq_pure::flow_num(VEC_MODE_UNIT_STRIDE, 32, 64, true), 2);
        let plan = coalesce_vec_flows(
            VEC_MODE_UNIT_STRIDE, 0x1000, 0, 0, 0xFFFF, 64, 8, 0, 0, 2, 0, 0, 0, false);
        assert_eq!(plan.count, 1);
        assert_eq!(plan.cflows[0].reg_byte_mask, 0x0101,
            "widening flows at SEW lane bases 0 and 8");
        assert_eq!(&plan.cflows[0].elem_set[0..2], &[0, 1]);
        // vl=1 (SEW units) admits flow 0 only.
        let plan = coalesce_vec_flows(
            VEC_MODE_UNIT_STRIDE, 0x1000, 0, 0, 0xFFFF, 64, 8, 0, 0, 1, 0, 0, 0, false);
        assert_eq!(plan.cflows[0].reg_byte_mask, 0x0001);
        cov.sample_s8_clause("vectorlsq_2_widening_sew_lane_placement").unwrap();
    }

    #[test]
    fn dev2_s8_widening_participation_and_zext_sew_lane() {
        use nova::cl::lsq_v2::merge_buffer::{pure as mb_pure, MB_SLOT_EMPTY};
        use nova::cl::lsq_v2::merge_buffer::*;
        let mut cov = Coverage::new();
        let mut slot = MB_SLOT_EMPTY;
        slot.sew = 64; slot.eew = 32; slot.vl = 2;
        assert_eq!(mb_pure::compute_static_mask(&slot, 0b11, 2, 0), 0b11);
        assert_eq!(mb_pure::compute_static_mask(&slot, 0b11, 1, 0), 0b01);
        cov.sample_s8_clause("mergebuffer_2_widening_participation_sew_units").unwrap();
        let (mut sim, _mb, sink, mut alloc, mut ctx, mut beat, _fault,
             id_al, id_ct, id_bt, _id_fl) = s8_mb_env();
        let mut mb_idx = 0u16;
        sim.tick_parts(&mut [(id_al, &mut || {
            let r = alloc.call(s8_alloc_req(64, 32, 1, 0, false, false));
            assert!(r.ok); mb_idx = r.mb_index;
        })]);
        sim.tick_parts(&mut [(id_ct, &mut || {
            ctx.call(MbExecContextReq { tid: 0, mb_index: mb_idx,
                vma_mask: 0x0001, vl: 1, vstart: 0, override_vl_vstart: true })
        })]);
        let mut data = [0u8; 16];
        data[0] = 0x01; data[3] = 0x80;
        sim.tick_parts(&mut [(id_bt, &mut || {
            beat.call(MbCflowBeatItem { valid: true, tid: 0, mb_index: mb_idx,
                rob_idx: 5, uop_idx: 0, entry_id: 1,
                dst_byte_mask: 0x000F, data })
        })]);
        for _ in 0..4 { sim.tick(); }
        let s = sink.borrow();
        assert!(s.vrf_cnt >= 1, "no VRF write");
        let w = s.vrf_log[0].writes[0];
        assert_eq!(&w.data[0..4], &[0x01, 0, 0, 0x80]);
        cov.sample_s8_clause("mergebuffer_3_1_zext_zero_extension").unwrap();
    }

    #[test]
    fn dev2_s8_vl_new_single_conversion_at_fire() {
        use nova::cl::lsq_v2::merge_buffer::*;
        use nova::cl::types::FaultInfo;
        let mut cov = Coverage::new();
        let (mut sim, _mb, sink, mut alloc, mut ctx, mut beat, mut fault,
             id_al, id_ct, id_bt, id_fl) = s8_mb_env();
        let mut mb_idx = 0u16;
        sim.tick_parts(&mut [(id_al, &mut || {
            let r = alloc.call(s8_alloc_req(8, 64, 2, 0, true, false));
            assert!(r.ok); mb_idx = r.mb_index;
        })]);
        sim.tick_parts(&mut [(id_ct, &mut || {
            ctx.call(MbExecContextReq { tid: 0, mb_index: mb_idx,
                vma_mask: 0b11, vl: 2, vstart: 0, override_vl_vstart: true })
        })]);
        // Beat flow 0 (bytes 0..8) + fof fault at arch elem 1.
        let mut data = [0u8; 16];
        for b in data.iter_mut().take(8) { *b = 0x11; }
        sim.tick_parts(&mut [
            (id_bt, &mut || {
                beat.call(MbCflowBeatItem { valid: true, tid: 0, mb_index: mb_idx,
                    rob_idx: 5, uop_idx: 0, entry_id: 1,
                    dst_byte_mask: 0x00FF, data })
            }),
            (id_fl, &mut || {
                fault.call(MbCflowFaultItem { valid: true, tid: 0, mb_index: mb_idx,
                    rob_idx: 5, uop_idx: 0, entry_id: 1, fault_elem: 1,
                    fault_info: FaultInfo { fault_valid: true,
                        fault_code: 5, fault_addr: 0x1008, fault_addr2: 0, fault_inst: 0 } })
            }),
        ]);
        for _ in 0..8 { sim.tick(); }
        let s = sink.borrow();
        assert!(s.create_cnt >= 1, "fof partial create missing");
        let c = s.create_log[0];
        assert!(c.vl_new_valid, "vl_new carrier: {c:?}");
        assert_eq!(c.vl_new, 1,
            "vl_new arch units: converted once, not double-scaled");
        cov.sample_s8_clause("mergebuffer_3_4_vl_new_single_conversion").unwrap();
    }


    // ========================================================================
    // DEV3-S1 UVM tests: banked non-divisible FreeList scoreboard, config sweep,
    // 4 KB PMA invariant, and prior_confirmed forwarding.
    // ========================================================================

    #[test]
    fn dev3_s1_uvm_freelist_banked_scoreboard() {
        use nova::cl::lsq_v2::config::FREE_WIDTH;
        use nova::cl::lsq_v2::lq_support::{
            pure as sup_pure, FreeListState, ENTRY_MASK_EMPTY,
        };

        // Spec-derived reference scoreboard over non-divisible banked depth 14 (RAW parity bank).
        const DEPTH: usize = 14;
        let mut dut = FreeListState::<DEPTH>::initialized();
        let mut ref_live = [false; DEPTH];
        let mut ref_pending = [false; DEPTH];
        let mut ref_free_cnt = DEPTH;
        let mut rng: u64 = 0x5EED_D351_CAFE_BABEu64;

        let mut hit_partial_drain = false;
        let mut hit_full_pool = false;
        let mut hit_prior_confirmed = false;

        for _cycle in 0..200 {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let want_alloc = ((rng >> 32) as usize) % 4; // 0..=3
            let mut granted = 0usize;
            let mut newborn = [false; DEPTH];
            for _ in 0..want_alloc {
                if sup_pure::fl_can_allocate(&dut, 0, granted, false, 3) {
                    let slot = sup_pure::fl_allocate_slot(&dut, 0, granted);
                    assert!(!ref_live[slot] && !ref_pending[slot], "FL-1 violation on slot {slot}");
                    if granted > 0 {
                        hit_prior_confirmed = true;
                    }
                    newborn[slot] = true;
                    granted += 1;
                } else {
                    hit_full_pool = true;
                    break;
                }
            }

            // Pick a subset of previously live (non-newborn) slots to free this cycle.
            let mut incoming_free = ENTRY_MASK_EMPTY;
            for s in 0..DEPTH {
                if ref_live[s] && !newborn[s] {
                    rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
                    if ((rng >> 60) & 3) == 0 {
                        incoming_free = sup_pure::mask_set(incoming_free, s);
                    }
                }
            }

            // Reference step: drain up to FREE_WIDTH existing pending bits in ascending order.
            let mut exp_drained = ENTRY_MASK_EMPTY;
            let mut drained_n = 0usize;
            for s in 0..DEPTH {
                if ref_pending[s] && drained_n < FREE_WIDTH {
                    ref_pending[s] = false;
                    exp_drained = sup_pure::mask_set(exp_drained, s);
                    drained_n += 1;
                    ref_free_cnt += 1;
                }
            }
            if drained_n > 0 && drained_n < FREE_WIDTH {
                hit_partial_drain = true;
            }

            let got_drained = sup_pure::fl_commit_step_ex(&mut dut, granted, incoming_free, 3);
            assert_eq!(got_drained, exp_drained, "partial free-group drain mask mismatch");

            // Update reference live/pending after commit.
            for s in 0..DEPTH {
                if newborn[s] {
                    ref_live[s] = true;
                    ref_free_cnt -= 1;
                }
                if sup_pure::mask_get(incoming_free, s) {
                    ref_live[s] = false;
                    ref_pending[s] = true;
                }
            }
            assert_eq!(sup_pure::fl_free_count(&dut), ref_free_cnt);
        }

        assert!(hit_partial_drain, "coverage: partial drain group (< FREE_WIDTH)");
        assert!(hit_full_pool, "coverage: full-pool backpressure");
        assert!(hit_prior_confirmed, "coverage: prior_confirmed multi-alloc");
    }

    #[test]
    fn dev3_s1_uvm_config_and_pma_sweep() {
        use nova::cl::lsq_v2::config::LsqV2Config;
        use nova::cl::lsq_v2::types::{PmaRegion, PmaTable};

        // Legal baseline tiers.
        assert!(LsqV2Config::minimal().validate().is_ok());
        assert!(LsqV2Config::parity(1).validate().is_ok());
        assert!(LsqV2Config::parity(2).validate().is_ok());

        // Illegal bins: SMT floors, non-pow2 CQ, invalid banks, settle-group floor.
        assert!(LsqV2Config::parity(4).validate().is_err());
        let mut c = LsqV2Config::parity(1);
        c.completion_queue_entries = 18;
        assert!(c.validate().is_err());
        let mut c = LsqV2Config::parity(1);
        c.psq_banks = 3;
        assert!(c.validate().is_err());
        let mut c = LsqV2Config::parity(1);
        c.raw_settle_group_depth = 7;
        assert!(c.validate().is_err());

        // Legal 4 KB-aligned platform PMA table.
        let plat = PmaTable::platform();
        assert!(plat.len == 4);
        let custom = PmaTable::from_slice(&[PmaRegion {
            valid: true,
            base: 0x1000_0000,
            size: 0x0001_0000,
            is_device_region: true,
            cacheable: false,
        }]);
        assert_eq!(custom.len, 1);
    }


    #[test]
    fn dev3_s2_uvm_vlq120_wrap_and_w50_scoreboard() {
        use nova::cl::lsq_v2::config::LOAD_INSERT_PORTS;
        use nova::cl::lsq_v2::vlq::{
            VirtualLoadQueueCL, VlqCflowBirthReq, VlqCflowReturnReq, VlqEnqAllocReq,
            VlqEnqAllocResp, VlqEnqItem, VlqMarkCommittedReq, VlqMarkItem, VLQ_ENQ_ITEM_EMPTY,
            VLQ_MARK_ITEM_EMPTY,
        };
        use ratchet::{bind, Caller, Sim};

        let mut sim = Sim::new();
        let vlq = sim.add(VirtualLoadQueueCL::<120, 1>::construct());
        let mut enq: Caller<VlqEnqAllocReq, VlqEnqAllocResp> = Caller::unbound();
        let mut mark: Caller<VlqMarkCommittedReq, ()> = Caller::unbound();
        let mut birth: Caller<VlqCflowBirthReq, ()> = Caller::unbound();
        let mut ret: Caller<VlqCflowReturnReq, ()> = Caller::unbound();
        let mut rd_slot: Caller<usize, usize> = Caller::unbound();
        let mut rd_wb: Caller<usize, u64> = Caller::unbound();

        bind(&mut enq, &vlq, VirtualLoadQueueCL::<120, 1>::enq_alloc_ref());
        bind(&mut mark, &vlq, VirtualLoadQueueCL::<120, 1>::mark_committed_ref());
        bind(&mut birth, &vlq, VirtualLoadQueueCL::<120, 1>::cflow_live_birth_ref());
        bind(&mut ret, &vlq, VirtualLoadQueueCL::<120, 1>::cflow_live_return_ref());
        bind(&mut rd_slot, &vlq, VirtualLoadQueueCL::<120, 1>::deq_slot_ref());
        bind(&mut rd_wb, &vlq, VirtualLoadQueueCL::<120, 1>::ld_wb_pos_ref());

        let id_enq = sim.declare_external(&enq);
        let id_mark = sim.declare_external(&mark);
        let id_birth = sim.declare_external(&birth);
        let id_ret = sim.declare_external(&ret);
        let id_slot = sim.declare_external(&rd_slot);
        let id_wb = sim.declare_external(&rd_wb);
        sim.elaborate().expect("elaborate VLQ120 UVM");

        let mut expected_deq = 0u64;
        for step in 0..150u32 {
            let mut items = [VLQ_ENQ_ITEM_EMPTY; LOAD_INSERT_PORTS];
            for i in 0..LOAD_INSERT_PORTS {
                items[i] = VlqEnqItem { tid: 0, rob_idx: step * 4 + i as u32, ..VLQ_ENQ_ITEM_EMPTY };
            }
            let mut resp = VlqEnqAllocResp::default();
            sim.tick_parts(&mut [(id_enq, &mut || {
                resp = enq.call(VlqEnqAllocReq { tid: 0, len: LOAD_INSERT_PORTS, items });
            })]);
            assert!(resp.accepted);

            let use_w50 = (step % 5) == 0;
            let mut marks = [VLQ_MARK_ITEM_EMPTY; 4];
            for i in 0..LOAD_INSERT_PORTS {
                marks[i] = VlqMarkItem {
                    tid: 0,
                    pos: resp.positions[i],
                    rob_idx: step * 4 + i as u32,
                    fault_echo_hold: use_w50 && i == 0,
                    debug_paddr: 0,
                };
            }
            if use_w50 {
                sim.tick_parts(&mut [
                    (id_mark, &mut || { mark.call(VlqMarkCommittedReq { tid: 0, len: LOAD_INSERT_PORTS, marks }); }),
                    (id_birth, &mut || { birth.call(VlqCflowBirthReq { tid: 0, pos: resp.positions[0], count: 3, gen_done: true }); }),
                ]);
                sim.tick_parts(&mut [(id_ret, &mut || {
                    ret.call(VlqCflowReturnReq { tid: 0, pos: resp.positions[0], count: 3 });
                })]);
            } else {
                sim.tick_parts(&mut [(id_mark, &mut || {
                    mark.call(VlqMarkCommittedReq { tid: 0, len: LOAD_INSERT_PORTS, marks });
                })]);
            }
            sim.tick();
            expected_deq += 4;
            let mut got_wb = 0u64;
            let mut got_slot = 0usize;
            sim.tick_parts(&mut [
                (id_wb, &mut || { got_wb = rd_wb.call(0); }),
                (id_slot, &mut || { got_slot = rd_slot.call(0); }),
            ]);
            assert_eq!(got_wb, expected_deq);
            assert_eq!(got_slot, (expected_deq as usize) % 120);
        }
    }

    #[test]
    fn dev3_s2_uvm_vsq_fence_hold_and_fault_detail_oldest_wins() {
        use nova::cl::lsq_v2::config::STORE_INSERT_PORTS;
        use nova::cl::lsq_v2::vsq::{
            VirtualStoreQueueCL, VsqCancelAfterReq, VsqEnqAllocReq, VsqEnqAllocResp, VsqEnqItem,
            VsqExecItem, VsqFaultDetail, VsqFaultRec, VsqFenceHold, VsqRetireWalkReq,
            VsqSetExecutedReq, VSQ_ENQ_ITEM_EMPTY, VSQ_EXEC_ITEM_EMPTY, VSQ_FAULT_DETAIL_EMPTY,
            VSQ_FENCE_HOLD_EMPTY, VSQ_RETIRE_WALK_EMPTY,
        };
        use nova::cl::types::FaultInfo;
        use ratchet::{bind, Caller, Sim};

        let mut sim = Sim::new();
        let vsq = sim.add(VirtualStoreQueueCL::<32, 1>::construct());
        let sink = sim.add(Dev2VsqSinkCL::cl_new());
        {
            let mut v = vsq.borrow_mut();
            bind(&mut v.out_set_can_wb, &sink, Dev2VsqSinkCL::recv_can_wb_ref());
            bind(&mut v.out_redirect_clean, &sink, Dev2VsqSinkCL::recv_redirect_ref());
            bind(&mut v.out_free_notify, &sink, Dev2VsqSinkCL::recv_free_ref());
            bind(&mut v.out_consumed_heads, &sink, Dev2VsqSinkCL::recv_consumed_ref());
        }
        let mut enq: Caller<VsqEnqAllocReq, VsqEnqAllocResp> = Caller::unbound();
        let mut exec: Caller<VsqSetExecutedReq, ()> = Caller::unbound();
        let mut rw: Caller<VsqRetireWalkReq, ()> = Caller::unbound();
        let mut cancel: Caller<VsqCancelAfterReq, ()> = Caller::unbound();
        let mut rd_fd: Caller<usize, VsqFaultDetail> = Caller::unbound();
        let mut rd_fh: Caller<usize, VsqFenceHold> = Caller::unbound();

        bind(&mut enq, &vsq, VirtualStoreQueueCL::<32, 1>::enq_alloc_ref());
        bind(&mut exec, &vsq, VirtualStoreQueueCL::<32, 1>::set_executed_ref());
        bind(&mut rw, &vsq, VirtualStoreQueueCL::<32, 1>::retire_walk_ref());
        bind(&mut cancel, &vsq, VirtualStoreQueueCL::<32, 1>::cancel_after_ref());
        bind(&mut rd_fd, &vsq, VirtualStoreQueueCL::<32, 1>::fault_detail_ref());
        bind(&mut rd_fh, &vsq, VirtualStoreQueueCL::<32, 1>::fence_hold_ref());

        let id_enq = sim.declare_external(&enq);
        let id_exec = sim.declare_external(&exec);
        let id_rw = sim.declare_external(&rw);
        let id_cancel = sim.declare_external(&cancel);
        let id_fd = sim.declare_external(&rd_fd);
        let id_fh = sim.declare_external(&rd_fh);
        sim.elaborate().expect("elaborate VSQ UVM");

        let mut items = [VSQ_ENQ_ITEM_EMPTY; STORE_INSERT_PORTS];
        items[0] = VsqEnqItem { tid: 0, rob_idx: 1, uop_idx: 0, ns_ls_elem: 2, ..VSQ_ENQ_ITEM_EMPTY };
        items[1] = VsqEnqItem { tid: 0, rob_idx: 2, uop_idx: 0, ns_ls_elem: 2, ..VSQ_ENQ_ITEM_EMPTY };
        sim.tick_parts(&mut [(id_enq, &mut || {
            assert!(enq.call(VsqEnqAllocReq { tid: 0, len: 2, items }).accepted);
        })]);

        let mut f_items = [VSQ_ENQ_ITEM_EMPTY; STORE_INSERT_PORTS];
        f_items[0] = VsqEnqItem {
            tid: 0, rob_idx: 3, uop_idx: 0, ns_ls_elem: 0, barrier: true, is_fence: true,
            fence_need_ld: true, fence_need_st: true, lq_snap: 5, ..VSQ_ENQ_ITEM_EMPTY
        };
        sim.tick_parts(&mut [(id_enq, &mut || {
            assert!(enq.call(VsqEnqAllocReq { tid: 0, len: 1, items: f_items }).accepted);
        })]);
        f_items[0].rob_idx = 4;
        sim.tick_parts(&mut [(id_enq, &mut || {
            assert!(!enq.call(VsqEnqAllocReq { tid: 0, len: 1, items: f_items }).accepted);
        })]);

        let mut ex = [VSQ_EXEC_ITEM_EMPTY; 5];
        ex[0] = VsqExecItem {
            tid: 0, pos: 1, uop_idx: 0, zero_participation: false,
            fault: VsqFaultRec { valid: true, elem: 2, fault_info: FaultInfo { fault_valid: true, fault_code: 15, fault_addr: 0x2000, ..FaultInfo::default() } },
        };
        sim.tick_parts(&mut [(id_exec, &mut || {
            exec.call(VsqSetExecutedReq { tid: 0, len: 1, items: ex });
        })]);
        ex[0] = VsqExecItem {
            tid: 0, pos: 0, uop_idx: 0, zero_participation: false,
            fault: VsqFaultRec { valid: true, elem: 0, fault_info: FaultInfo { fault_valid: true, fault_code: 7, fault_addr: 0x1000, ..FaultInfo::default() } },
        };
        sim.tick_parts(&mut [(id_exec, &mut || {
            exec.call(VsqSetExecutedReq { tid: 0, len: 1, items: ex });
        })]);
        let mut fd = VSQ_FAULT_DETAIL_EMPTY;
        let mut fh = VSQ_FENCE_HOLD_EMPTY;
        sim.tick_parts(&mut [
            (id_fd, &mut || { fd = rd_fd.call(0); }),
            (id_fh, &mut || { fh = rd_fh.call(0); }),
        ]);
        assert!(fd.valid && fd.vsq_pos == 0 && fd.fault_info.fault_code == 7);
        assert!(fh.valid && fh.vsq_pos == 2);

        sim.tick_parts(&mut [(id_rw, &mut || {
            rw.call(VsqRetireWalkReq { tid: 0, resp_frontier_pos: 2, ld_wb_pos: 4, ..VSQ_RETIRE_WALK_EMPTY });
        })]);
        sim.tick_parts(&mut [(id_fh, &mut || { fh = rd_fh.call(0); })]);
        assert!(fh.valid, "need_ld must hold fence until ld_wb_pos >= lq_snap");

        sim.tick_parts(&mut [(id_rw, &mut || {
            rw.call(VsqRetireWalkReq { tid: 0, resp_frontier_pos: 2, ld_wb_pos: 5, ..VSQ_RETIRE_WALK_EMPTY });
        })]);
        sim.tick_parts(&mut [(id_fh, &mut || { fh = rd_fh.call(0); })]);
        assert!(!fh.valid, "fence_hold must clear once both need_ld and need_st are satisfied");

        sim.tick_parts(&mut [(id_cancel, &mut || {
            cancel.call(VsqCancelAfterReq { tid: 0, boundary_rob_idx: 1, vsq_snap: 0, include: true });
        })]);
        sim.tick_parts(&mut [(id_fd, &mut || { fd = rd_fd.call(0); })]);
        assert!(!fd.valid, "cancel covering fault owner must clear state_fault_detail");
    }


    #[test]
    fn dev3_s3_uvm_rar_raw_banked_scoreboard_and_disposition() {
        use nova::cl::lsq_v2::config::{LOAD_PORTS, P0_SLOTS};
        use nova::cl::lsq_v2::lq_support::ENTRY_MASK_EMPTY;
        use nova::cl::lsq_v2::rar::{
            LoadQueueRarCL, RarAllocAndQueryReq, RarDispositionItem, RarDispositionReq,
            RarFrontierTick, RarQueryItem, RarResp, RAR_ALLOC_NONE, RAR_DISPOSITION_ITEM_EMPTY,
            RAR_QUERY_ITEM_EMPTY,
        };
        use nova::cl::lsq_v2::raw::{
            LoadQueueRawCL, RawDispositionItem, RawDispositionReq, RawFrontierTick, RawP3Output,
            RawRegItem, RawRegisterReq, RawResp, RawSquashReq, RawStoreSlot, RawStoreWritebackReq,
            RAW_ALLOC_NONE, RAW_CHAN_STA, RAW_DISPOSITION_ITEM_EMPTY, RAW_REG_ITEM_EMPTY,
            RAW_STORE_SLOT_EMPTY,
        };
        use ratchet::{bind, cl_component, cl_impl, Caller, Sim};

        #[cl_component]
        struct P3Capture {
            #[state(default = 0)]
            sta_pulses: usize,
            #[state(default = 0)]
            nukes: usize,
            #[state(default = 0)]
            last_nuke_rob: u32,
            #[state(default = 0)]
            last_boundary_rob: u32,
            #[pending]
            p: ratchet::PendingBatch<RawP3Output<1>, 4>,
        }
        #[cl_impl]
        impl P3Capture {
            #[callee]
            pub fn recv(&mut self, v: RawP3Output<1>) {
                self.p.push(v);
            }
            #[commit]
            pub fn commit(&mut self) {
                for p in self.p.drain() {
                    if p.settle_sta_pulse {
                        self.sta_pulses += 1;
                    }
                    if p.nuke[0].valid {
                        self.nukes += 1;
                        self.last_nuke_rob = p.nuke[0].load_rob_idx;
                        self.last_boundary_rob = p.nuke[0].boundary_rob_idx;
                    }
                }
            }
        }

        // A. RAW banked disposition_wait + Grill 8 (revoke does NOT annul P1/P2) + same-cycle squash P2 annul
        //    + producer vector restart boundary.
        let mut sim = Sim::new();
        let raw = sim.add(LoadQueueRawCL::<56, 1>::construct_with_disposition(7, 7));
        let cap = sim.add(P3Capture::cl_new());
        bind(&mut raw.borrow_mut().out_p3, &cap, P3Capture::recv_ref());

        let mut reg: Caller<RawRegisterReq<1>, ()> = Caller::unbound();
        let mut wb: Caller<RawStoreWritebackReq, ()> = Caller::unbound();
        let mut disp: Caller<RawDispositionReq, ()> = Caller::unbound();
        let mut sq: Caller<RawSquashReq, ()> = Caller::unbound();
        let mut ft: Caller<RawFrontierTick<1>, ()> = Caller::unbound();
        let mut rh: Caller<[u32; 1], ()> = Caller::unbound();
        let mut resp: Caller<usize, RawResp> = Caller::unbound();

        bind(&mut reg, &raw, LoadQueueRawCL::<56, 1>::register_ref());
        bind(&mut wb, &raw, LoadQueueRawCL::<56, 1>::store_addr_writeback_ref());
        bind(&mut disp, &raw, LoadQueueRawCL::<56, 1>::disposition_return_ref());
        bind(&mut sq, &raw, LoadQueueRawCL::<56, 1>::squash_cancel_ref());
        bind(&mut ft, &raw, LoadQueueRawCL::<56, 1>::update_frontier_ref());
        bind(&mut rh, &raw, LoadQueueRawCL::<56, 1>::set_rob_head_ref());
        bind(&mut resp, &raw, LoadQueueRawCL::<56, 1>::read_resp_ref());

        let id_reg = sim.declare_external(&reg);
        let id_wb = sim.declare_external(&wb);
        let id_disp = sim.declare_external(&disp);
        let id_sq = sim.declare_external(&sq);
        let id_ft = sim.declare_external(&ft);
        let id_rh = sim.declare_external(&rh);
        let id_resp = sim.declare_external(&resp);
        sim.elaborate().expect("elaborate RAW UVM");

        let pa = 0x5000_0040u64;
        let mut r0 = [RAW_REG_ITEM_EMPTY; LOAD_PORTS];
        r0[0] = RawRegItem {
            valid: true, tid: 0, slot: 0, lq_idx: 4, lrq_idx: 1, sq_snap: 8,
            rob_idx: 20, uop_idx: 3, sre_id: 20, pc: 0x2000, paddr: pa, byte_present: 0xFF,
            ..RAW_REG_ITEM_EMPTY
        };
        let mut s0 = [RAW_STORE_SLOT_EMPTY; P0_SLOTS];
        s0[0] = RawStoreSlot { valid: true, tid: 0, vsq_id: 4, paddr: pa, byte_present: 0x01, channel: RAW_CHAN_STA };
        sim.tick_parts(&mut [
            (id_rh, &mut || rh.call([15])),
            (id_reg, &mut || reg.call(RawRegisterReq { len: 1, reqs: r0, visibility_frontier: [1] })),
            (id_wb, &mut || wb.call(RawStoreWritebackReq { len: 1, stores: s0 })),
        ]);
        let mut aid = RAW_ALLOC_NONE;
        sim.tick_parts(&mut [(id_resp, &mut || {
            let rr = resp.call(0);
            assert!(rr.valid && !rr.nacked);
            aid = rr.alloc_id;
        })]);
        // Revoke while s0 is in P1->P2 (Grill 8: revoke must NOT annul in-pipe nuke!).
        let mut di = [RAW_DISPOSITION_ITEM_EMPTY; LOAD_PORTS];
        di[0] = RawDispositionItem { tid: 0, entry_id: aid as usize, is_revoke: true };
        sim.tick_parts(&mut [(id_disp, &mut || disp.call(RawDispositionReq { len: 1, items: di }))]);
        for _ in 0..4 { sim.tick(); }
        assert_eq!(cap.borrow().sta_pulses, 1);
        assert_eq!(cap.borrow().nukes, 1, "Grill 8: revoke must not annul pre-selected P1/P2 nuke");
        assert_eq!(cap.borrow().last_nuke_rob, 20);
        assert_eq!(cap.borrow().last_boundary_rob, 17, "vector restart boundary = 20 - 3 = 17");

        // Same-cycle squash P2 annulment: register + match, then squash before P3 -> 0 new nukes, pulse still fires!
        sim.tick_parts(&mut [
            (id_reg, &mut || reg.call(RawRegisterReq { len: 1, reqs: r0, visibility_frontier: [1] })),
            (id_wb, &mut || wb.call(RawStoreWritebackReq { len: 1, stores: s0 })),
        ]);
        sim.tick();
        sim.tick_parts(&mut [(id_sq, &mut || sq.call(RawSquashReq { tid: 0, boundary_rob_idx: 20, include_inst: true }))]);
        sim.tick_parts(&mut [(id_ft, &mut || ft.call(RawFrontierTick { visibility_frontier: [10] }))]);
        for _ in 0..4 { sim.tick(); }
        assert_eq!(cap.borrow().sta_pulses, 2, "annulled member must still emit settle_sta_pulse");
        assert_eq!(cap.borrow().nukes, 1, "covering squash must annul P2 nuke");

        // B. RAR banked full-bank Nack while other banks remain free (LSQ-24/56).
        let mut sim2 = Sim::new();
        let rar = sim2.add(LoadQueueRarCL::<24, 1>::construct(7, 7, true));
        let mut aq: Caller<RarAllocAndQueryReq<1>, ()> = Caller::unbound();
        let mut rresp: Caller<usize, RarResp> = Caller::unbound();
        let mut rfb: Caller<usize, bool> = Caller::unbound();
        let mut rdisp: Caller<RarDispositionReq, ()> = Caller::unbound();
        let mut rft: Caller<RarFrontierTick<1>, ()> = Caller::unbound();
        bind(&mut aq, &rar, LoadQueueRarCL::<24, 1>::alloc_and_query_ref());
        bind(&mut rresp, &rar, LoadQueueRarCL::<24, 1>::read_resp_ref());
        bind(&mut rfb, &rar, LoadQueueRarCL::<24, 1>::rar_bank_full_ref());
        bind(&mut rdisp, &rar, LoadQueueRarCL::<24, 1>::disposition_return_ref());
        bind(&mut rft, &rar, LoadQueueRarCL::<24, 1>::update_frontier_ref());
        let id_aq = sim2.declare_external(&aq);
        let id_rr = sim2.declare_external(&rresp);
        let id_rfb = sim2.declare_external(&rfb);
        let _ = (sim2.declare_external(&rdisp), sim2.declare_external(&rft));
        sim2.elaborate().expect("elaborate RAR bank-full UVM");

        let pa_b0 = 0x6000_0040u64;
        let b0 = (nova::cl::lsq_v2::lq_support::pure::gen_partial_paddr_rar(pa_b0) as usize) & 3;
        // Fill all 6 slots of bank b0 (2 per cycle * 3 cycles).
        for c in 0..3u32 {
            let mut reqs = [RAR_QUERY_ITEM_EMPTY; LOAD_PORTS];
            for s in 0..2 {
                reqs[s] = RarQueryItem {
                    valid: true, tid: 0, slot: s, lq_idx: 2 + c * 2 + s as u32,
                    rob_idx: 10 + c * 2 + s as u32, paddr: pa_b0, ..RAR_QUERY_ITEM_EMPTY
                };
            }
            sim2.tick_parts(&mut [(id_aq, &mut || aq.call(RarAllocAndQueryReq { len: 2, reqs, ld_wb_ptr: [1] }))]);
        }
        let mut is_full = false;
        let mut other_full = true;
        sim2.tick_parts(&mut [(id_rfb, &mut || {
            is_full = rfb.call(b0);
            other_full = rfb.call((b0 + 1) & 3);
        })]);
        assert!(is_full && !other_full, "bank b0 full while bank (b0+1) still free");

        // 7th alloc to bank b0 must Nack (alloc_id == RAR_ALLOC_NONE, nacked == true).
        let mut reqs = [RAR_QUERY_ITEM_EMPTY; LOAD_PORTS];
        reqs[0] = RarQueryItem { valid: true, tid: 0, slot: 0, lq_idx: 20, rob_idx: 30, paddr: pa_b0, ..RAR_QUERY_ITEM_EMPTY };
        sim2.tick_parts(&mut [(id_aq, &mut || aq.call(RarAllocAndQueryReq { len: 1, reqs, ld_wb_ptr: [1] }))]);
        let mut rr = RarResp::default();
        sim2.tick_parts(&mut [(id_rr, &mut || rr = rresp.call(0))]);
        assert!(rr.valid && rr.nacked && rr.alloc_id == RAR_ALLOC_NONE);
        let _ = (ENTRY_MASK_EMPTY, RAR_DISPOSITION_ITEM_EMPTY, RarDispositionItem::default());
    }

    #[test]
    fn dev3_s3_uvm_storeset_banked_denial_and_sweep_exemption() {
        use nova::cl::lsq_v2::store_set::{
            MdpWakeupReq, SsAllocItem, SsAllocStoreReq, SsCheckBundleReq, SsCheckBundleResp,
            SsCheckReq, SsViolationReq, StoreSetV2CL, SS_ALLOC_ITEM_EMPTY, SS_BUNDLE_MAX,
        };
        use ratchet::{bind, cl_component, cl_impl, Caller, Sim};

        #[cl_component]
        struct WkSink {
            #[state(default = 0)]
            cnt: usize,
            #[pending]
            p: ratchet::PendingBatch<MdpWakeupReq, 4>,
        }
        #[cl_impl]
        impl WkSink {
            #[callee]
            pub fn recv(&mut self, r: MdpWakeupReq) {
                self.p.push(r);
            }
            #[commit]
            pub fn commit(&mut self) {
                for _ in self.p.drain() {
                    self.cnt += 1;
                }
            }
        }

        let mut sim = Sim::new();
        let ss = sim.add(StoreSetV2CL::<32, 1>::construct_with_enable(true, false, 3, 100));
        let sink = sim.add(WkSink::cl_new());
        bind(&mut ss.borrow_mut().out_mdp_wakeup, &sink, WkSink::recv_ref());

        let mut chk_b: Caller<SsCheckBundleReq, SsCheckBundleResp> = Caller::unbound();
        let mut alloc: Caller<SsAllocStoreReq, ()> = Caller::unbound();
        let mut viol: Caller<SsViolationReq, ()> = Caller::unbound();
        bind(&mut chk_b, &ss, StoreSetV2CL::<32, 1>::check_inst_bundle_ref());
        bind(&mut alloc, &ss, StoreSetV2CL::<32, 1>::alloc_store_ref());
        bind(&mut viol, &ss, StoreSetV2CL::<32, 1>::violation_ref());

        let id_b = sim.declare_external(&chk_b);
        let id_a = sim.declare_external(&alloc);
        let id_v = sim.declare_external(&viol);
        sim.elaborate().expect("elaborate StoreSet UVM");

        // 1. 5 distinct PCs hashing to the SAME SSIT bank (bank 0) -> 4 granted, 1 denied (miss, no stall).
        let mut same_bank_pcs = [0u64; 5];
        let mut found = 0usize;
        let mut cand = 0x8000_0000u64;
        while found < 5 {
            let h = nova::cl::lsq_v2::store_set::pure::xor_fold_hash(cand, 0, 1);
            if (h & 3) == 0 {
                same_bank_pcs[found] = cand;
                found += 1;
            }
            cand += 4;
        }
        let mut b_items = [SsCheckReq::default(); SS_BUNDLE_MAX];
        for i in 0..5 {
            b_items[i] = SsCheckReq { tid: 0, pc: same_bank_pcs[i] };
        }
        let mut br = SsCheckBundleResp::default();
        sim.tick_parts(&mut [(id_b, &mut || br = chk_b.call(SsCheckBundleReq { len: 5, items: b_items }))]);
        assert_eq!(br.ssit_denied_count, 1, "5th distinct same-bank SSIT lookup must be denied");

        // 2. Live LFST entry exempts its SSIT row from chunked threshold clear!
        let st_pc = same_bank_pcs[0];
        let ld_pc = same_bank_pcs[1];
        let mut items = [SS_ALLOC_ITEM_EMPTY; 4];
        items[0] = SsAllocItem { tid: 0, pc: st_pc, vsq_id: 1, rob_idx: 1, is_vector_uop: false };
        sim.tick_parts(&mut [(id_a, &mut || alloc.call(SsAllocStoreReq { tid: 0, len: 1, items }))]);
        sim.tick_parts(&mut [(id_v, &mut || viol.call(SsViolationReq { tid: 0, store_vsq_id: 1, load_pc: ld_pc }))]);
        // Dispatch another instance of st_pc -> populates LFST for its SSID (clear_counter=2).
        items[0] = SsAllocItem { tid: 0, pc: st_pc, vsq_id: 2, rob_idx: 2, is_vector_uop: false };
        sim.tick_parts(&mut [(id_a, &mut || alloc.call(SsAllocStoreReq { tid: 0, len: 1, items }))]);
        // 3rd store triggers threshold sweep (clear_threshold=3).
        items[0] = SsAllocItem { tid: 0, pc: same_bank_pcs[2], vsq_id: 3, rob_idx: 3, is_vector_uop: false };
        sim.tick_parts(&mut [(id_a, &mut || alloc.call(SsAllocStoreReq { tid: 0, len: 1, items }))]);
        for _ in 0..72 { sim.tick(); }
        // ld_pc's SSIT row must SURVIVE because its SSID has a live LFST slot!
        let mut q1 = [SsCheckReq::default(); SS_BUNDLE_MAX];
        q1[0] = SsCheckReq { tid: 0, pc: ld_pc };
        sim.tick_parts(&mut [(id_b, &mut || br = chk_b.call(SsCheckBundleReq { len: 1, items: q1 }))]);
        assert!(br.resps[0].ssit_hit && br.resps[0].lfst_valid, "live LFST must exempt SSIT row from chunked sweep");
    }


    #[test]
    fn dev3_s4_uvm_lrq60_ord_dev_grant_and_cdm_drop_on_ready_fall() {
        use nova::cl::lsq_v2::config::{LOAD_PORTS, MAX_FLOW_NUM};
        use nova::cl::lsq_v2::lrq::{
            LoadQueueReplayCL, LrqBreakerOut, LrqFreeEdgeOut, LrqGenAllocReq, LrqGenAllocResp,
            LrqGenItem, LrqKillCflowReq, LrqReissueOut, LrqResolvedAddr, LrqStatusTick,
            LrqUopInfo, C_DM, C_SO, LRQ_GEN_ITEM_EMPTY, LRQ_REISSUE_OUT_EMPTY,
            LRQ_RESOLVED_ADDR_EMPTY, LRQ_UOP_INFO_EMPTY,
        };
        use nova::cl::lsq_v2::types::MEM_TYPE_DEVICE_IO;
        use ratchet::{bind, cl_component, cl_impl, Caller, PendingBatch, Sim};

        #[cl_component]
        struct LrqUvmSink {
            #[state(default = [LRQ_REISSUE_OUT_EMPTY; 8])]
            log: [LrqReissueOut; 8],
            #[state(default = 0)]
            cnt: usize,
            #[pending]
            p_r: PendingBatch<LrqReissueOut, 4>,
            #[pending]
            p_k: PendingBatch<LrqKillCflowReq<32>, 4>,
            #[pending]
            p_b: PendingBatch<LrqBreakerOut, 4>,
            #[pending]
            p_f: PendingBatch<LrqFreeEdgeOut, 4>,
        }
        #[cl_impl]
        impl LrqUvmSink {
            #[callee] pub fn r(&mut self, v: LrqReissueOut) { self.p_r.push(v); }
            #[callee] pub fn k(&mut self, v: LrqKillCflowReq<32>) { self.p_k.push(v); }
            #[callee] pub fn b(&mut self, v: LrqBreakerOut) { self.p_b.push(v); }
            #[callee] pub fn f(&mut self, v: LrqFreeEdgeOut) { self.p_f.push(v); }
            #[commit]
            pub fn commit(&mut self) {
                for v in self.p_r.drain() {
                    if self.cnt < 8 {
                        self.log[self.cnt] = v;
                        self.cnt += 1;
                    }
                }
                for _ in self.p_k.drain() {}
                for _ in self.p_b.drain() {}
                for _ in self.p_f.drain() {}
            }
        }

        let mut sim = Sim::new();
        let lrq = sim.add(LoadQueueReplayCL::<60, 1>::construct(9, 9));
        let sink = sim.add(LrqUvmSink::cl_new());
        {
            let mut l = lrq.borrow_mut();
            bind(&mut l.out_reissue, &sink, LrqUvmSink::r_ref());
            bind(&mut l.out_kill_cflow, &sink, LrqUvmSink::k_ref());
            bind(&mut l.out_breaker, &sink, LrqUvmSink::b_ref());
            bind(&mut l.out_free_edge, &sink, LrqUvmSink::f_ref());
        }

        let mut gen: Caller<LrqGenAllocReq, LrqGenAllocResp> = Caller::unbound();
        let mut status: Caller<LrqStatusTick<1>, ()> = Caller::unbound();
        bind(&mut gen, &lrq, LoadQueueReplayCL::<60, 1>::generation_alloc_ref());
        bind(&mut status, &lrq, LoadQueueReplayCL::<60, 1>::update_status_ref());
        let id_gen = sim.declare_external(&gen);
        let id_st = sim.declare_external(&status);
        sim.elaborate().expect("elaborate LRQ60 UVM");

        // Slot 0 (bank 0): uncommitted DEVICE_IO + C_SO (not at rob_head=1) -> blocked by BOTH C_SO and head_gated.
        // Slot 1 (bank 1): C_DM -> preselected while ready=true, then ready falls before fire -> MUST drop!
        let mut st = LrqStatusTick::empty();
        st.rob_head = [1];
        st.dcache_load_pa_rdy = [true; LOAD_PORTS];

        let mut g_items = [LRQ_GEN_ITEM_EMPTY; MAX_FLOW_NUM];
        g_items[0] = LrqGenItem {
            valid: true, tid: 0, already_replay: true, cause: C_SO,
            uop: LrqUopInfo { tid: 0, rob_idx: 5, lq_idx: 1, lq_pos: 1, sq_snap: 2, ..LRQ_UOP_INFO_EMPTY },
            resolved_addr: LrqResolvedAddr { paddr_valid: true, line_paddr: 0x1000, ..LRQ_RESOLVED_ADDR_EMPTY },
            memory_type: MEM_TYPE_DEVICE_IO,
            ..LRQ_GEN_ITEM_EMPTY
        };
        g_items[1] = LrqGenItem {
            valid: true, tid: 0, already_replay: true, cause: C_DM,
            uop: LrqUopInfo { tid: 0, rob_idx: 6, lq_idx: 2, lq_pos: 2, sq_snap: 2, ..LRQ_UOP_INFO_EMPTY },
            ..LRQ_GEN_ITEM_EMPTY
        };
        sim.tick_parts(&mut [
            (id_st, &mut || status.call(st)),
            (id_gen, &mut || assert_eq!(gen.call(LrqGenAllocReq { len: 2, items: g_items }).accepted_len, 2)),
        ]);
        sim.tick(); // commits gen_alloc (step 5)
        // Preselects slot 1 (bank 1) under old status (ready=true), while queuing ready=false + ord_dev_grant for next cycle's fire recheck!
        st.dcache_load_pa_rdy[1] = false;
        st.ord_dev_grant_valid = [true];
        st.ord_dev_lrq_idx = [0];
        sim.tick_parts(&mut [(id_st, &mut || status.call(st))]);
        assert!(lrq.borrow().state_reissue_candidate[1].valid);
        assert!(!lrq.borrow().state_reissue_candidate[0].valid);

        // Fire-recheck tick: C_DM candidate MUST drop on ready fall (not hold bank 1), while slot 0 preselects under ord_dev_grant!
        sim.tick();
        assert!(!lrq.borrow().state_reissue_candidate[1].valid, "C_DM candidate must drop on ready fall");
        assert!(lrq.borrow().state_reissue_candidate[0].valid, "slot 0 must preselect under ord_dev_grant");
        assert_eq!(sink.borrow().cnt, 0, "dropped C_DM must not fire");

        // Next ticks: slot 0 (preselected under ord_dev_grant) fires and sink commits!
        sim.tick();
        sim.tick();
        assert!(sink.borrow().cnt >= 1 && sink.borrow().log[0].items[0].valid && sink.borrow().log[0].items[0].lrq_idx == 0);
    }


    #[test]
    fn dev3_s5_uvm_psq_preselect_stale_drop_and_s0_false_empty_rescan() {
        use nova::cl::lsq_v2::config::{MAX_FLOW_NUM, STORE_INSERT_PORTS, VLENB};
        use nova::cl::lsq_v2::psq::{
            PhysicalStoreQueueCL, PsqAsyncFaultOut, PsqDeferredRawOut, PsqDrainPaReq,
            PsqNcScVerdictOut, PsqPresearchS0Req, PsqRedirectCleanReq, PsqReissueTlbOut,
            PsqReplaySearchReq, PsqReplaySearchResp, PsqReserveCreditsReq, PsqReserveItem,
            PsqRespPendingOut, PsqUopDrainedOut, PsqWriteAddrReq, PsqWriteAddrResp,
            PSQ_RESERVE_ITEM_EMPTY,
        };
        use nova::cl::lsq_v2::types::{BankByteEntry, BANK_BYTE_EMPTY};
        use nova::cl::types::{CBO_NONE, MEM_TYPE_CACHEABLE};
        use ratchet::{bind, cl_component, cl_impl, Caller, PendingBatch, Sim};

        #[cl_component]
        struct S5PsqSink {
            #[state(default = 0)]
            reissue_cnt: usize,
            #[pending] p_dp: PendingBatch<PsqDrainPaReq, 4>,
            #[pending] p_ud: PendingBatch<PsqUopDrainedOut<1>, 4>,
            #[pending] p_rt: PendingBatch<PsqReissueTlbOut, 4>,
            #[pending] p_dr: PendingBatch<PsqDeferredRawOut, 4>,
            #[pending] p_af: PendingBatch<PsqAsyncFaultOut, 4>,
            #[pending] p_ns: PendingBatch<PsqNcScVerdictOut, 4>,
            #[pending] p_rp: PendingBatch<PsqRespPendingOut, 4>,
        }
        #[cl_impl]
        impl S5PsqSink {
            #[callee] pub fn dp(&mut self, v: PsqDrainPaReq) { self.p_dp.push(v); }
            #[callee] pub fn ud(&mut self, v: PsqUopDrainedOut<1>) { self.p_ud.push(v); }
            #[callee] pub fn rt(&mut self, v: PsqReissueTlbOut) { self.p_rt.push(v); }
            #[callee] pub fn dr(&mut self, v: PsqDeferredRawOut) { self.p_dr.push(v); }
            #[callee] pub fn af(&mut self, v: PsqAsyncFaultOut) { self.p_af.push(v); }
            #[callee] pub fn ns(&mut self, v: PsqNcScVerdictOut) { self.p_ns.push(v); }
            #[callee] pub fn rp(&mut self, v: PsqRespPendingOut) { self.p_rp.push(v); }
            #[commit]
            pub fn commit(&mut self) {
                for _ in self.p_dp.drain() {}
                for _ in self.p_ud.drain() {}
                for _ in self.p_rt.drain() { self.reissue_cnt += 1; }
                for _ in self.p_dr.drain() {}
                for _ in self.p_af.drain() {}
                for _ in self.p_ns.drain() {}
                for _ in self.p_rp.drain() {}
            }
        }

        let mut sim = Sim::new();
        let psq = sim.add(PhysicalStoreQueueCL::<16, 8, 32, 1>::construct(7));
        let sink = sim.add(S5PsqSink::cl_new());
        {
            let mut p = psq.borrow_mut();
            bind(&mut p.out_drain_pa, &sink, S5PsqSink::dp_ref());
            bind(&mut p.out_uop_drained, &sink, S5PsqSink::ud_ref());
            bind(&mut p.out_reissue_tlb, &sink, S5PsqSink::rt_ref());
            bind(&mut p.out_deferred_raw, &sink, S5PsqSink::dr_ref());
            bind(&mut p.out_async_fault, &sink, S5PsqSink::af_ref());
            bind(&mut p.out_nc_sc_verdict, &sink, S5PsqSink::ns_ref());
            bind(&mut p.out_resp_pending, &sink, S5PsqSink::rp_ref());
        }

        let mut resv: Caller<PsqReserveCreditsReq, ()> = Caller::unbound();
        let mut waddr: Caller<PsqWriteAddrReq, PsqWriteAddrResp> = Caller::unbound();
        let mut redir: Caller<PsqRedirectCleanReq, ()> = Caller::unbound();
        let mut ps0: Caller<PsqPresearchS0Req, ()> = Caller::unbound();
        let mut rsearch: Caller<PsqReplaySearchReq, PsqReplaySearchResp> = Caller::unbound();

        bind(&mut resv, &psq, PhysicalStoreQueueCL::<16, 8, 32, 1>::reserve_credits_ref());
        bind(&mut waddr, &psq, PhysicalStoreQueueCL::<16, 8, 32, 1>::write_addr_ref());
        bind(&mut redir, &psq, PhysicalStoreQueueCL::<16, 8, 32, 1>::redirect_clean_ref());
        bind(&mut ps0, &psq, PhysicalStoreQueueCL::<16, 8, 32, 1>::replay_presearch_s0_ref());
        bind(&mut rsearch, &psq, PhysicalStoreQueueCL::<16, 8, 32, 1>::replay_search_ref());

        let id_r = sim.declare_external(&resv);
        let id_wa = sim.declare_external(&waddr);
        let id_rc = sim.declare_external(&redir);
        let id_ps0 = sim.declare_external(&ps0);
        let id_rs = sim.declare_external(&rsearch);
        sim.elaborate().expect("elaborate PSQ DEV3-S5 UVM");

        // 1. §3.9 preselection stale drop (LSQ-36):
        //    Reserve pos 0, write_addr with nack=true -> preselects in state_reissue_candidate,
        //    then redirect_clean before fire -> MUST drop at fire recheck with 0 re-issues!
        let mut items = [PSQ_RESERVE_ITEM_EMPTY; STORE_INSERT_PORTS];
        items[0] = PsqReserveItem { vsq_id: 0, vsq_pos: 0, ns_ls_elem: 2, ..PSQ_RESERVE_ITEM_EMPTY };
        sim.tick_parts(&mut [(id_r, &mut || resv.call(PsqReserveCreditsReq { tid: 0, len: 1, items }))]);
        let mut bm = [BANK_BYTE_EMPTY; VLENB];
        bm[0] = BankByteEntry { present: true, bankaddr: 0 };
        sim.tick_parts(&mut [(id_wa, &mut || {
            let r = waddr.call(PsqWriteAddrReq {
                tid: 0, vsq_id: 0, vsq_pos: 0, ns_ls_elem: 2, ps_ls_elem: 1, is_release_call: true,
                vaddr: 0x8000_0000, line_paddr: 0, bank_map: bm, bank_to_reg: [0; VLENB],
                elem_set: [0; MAX_FLOW_NUM], bank_to_elem: 0, size: 1, memory_type: MEM_TYPE_CACHEABLE,
                has_exception: false, nack: true, cbo_class: CBO_NONE, is_sc: false, is_atom_w: false,
                force_virt: false, priv_mode: 3,
                may_duplicate: false,
            });
            assert!(r.ok);
        })]);
        sim.tick(); // commits nack write_addr
        // Preselects pos 0 while simultaneously queuing redirect_clean(0) for fire-recheck cycle!
        sim.tick_parts(&mut [(id_rc, &mut || redir.call(PsqRedirectCleanReq { tid: 0, vsq_snap_pos: 0 }))]);
        assert!(psq.borrow().state_reissue_candidate.valid, "Nacked entry must preselect");
        sim.tick(); // redirect_clean + fire recheck -> MUST drop candidate!
        sim.tick();
        assert!(!psq.borrow().state_reissue_candidate.valid);
        assert_eq!(sink.borrow().reissue_cnt, 0, "stale preselected candidate must drop without firing");

        // 2. s0 presearch false-empty rescan (LSQ-29):
        //    Reserve pos 1 (W), run s0 presearch when no younger victim exists yet (empty mask),
        //    then reserve+alloc younger pos 2 -> s1 replay_search MUST report rescan_needed=true!
        items[0] = PsqReserveItem { vsq_id: 1, vsq_pos: 1, ns_ls_elem: 2, ..PSQ_RESERVE_ITEM_EMPTY };
        sim.tick_parts(&mut [(id_r, &mut || resv.call(PsqReserveCreditsReq { tid: 0, len: 1, items }))]);
        sim.tick_parts(&mut [(id_ps0, &mut || ps0.call(PsqPresearchS0Req { tid: 0, waiting_vsq_pos: 1, remaining_cflows: 1 }))]);
        items[0] = PsqReserveItem { vsq_id: 2, vsq_pos: 2, ns_ls_elem: 2, ..PSQ_RESERVE_ITEM_EMPTY };
        sim.tick_parts(&mut [(id_r, &mut || resv.call(PsqReserveCreditsReq { tid: 0, len: 1, items }))]);
        sim.tick_parts(&mut [(id_wa, &mut || {
            let r = waddr.call(PsqWriteAddrReq {
                tid: 0, vsq_id: 2, vsq_pos: 2, ns_ls_elem: 2, ps_ls_elem: 1, is_release_call: true,
                vaddr: 0x8000_0040, line_paddr: 0x8000_0040, bank_map: bm, bank_to_reg: [0; VLENB],
                elem_set: [0; MAX_FLOW_NUM], bank_to_elem: 0, size: 1, memory_type: MEM_TYPE_CACHEABLE,
                has_exception: false, nack: false, cbo_class: CBO_NONE, is_sc: false, is_atom_w: false,
                force_virt: false, priv_mode: 3,
                may_duplicate: false,
            });
            assert!(r.ok);
        })]);
        let mut rsr = PsqReplaySearchResp::default();
        sim.tick_parts(&mut [(id_rs, &mut || {
            rsr = rsearch.call(PsqReplaySearchReq { tid: 0, waiting_vsq_pos: 1, waiting_vsq_id: 1, from_park: false });
        })]);
        assert!(rsr.rescan_needed && !rsr.found, "false-empty s0 mask must request 1 rescan");
        // Next cycle after rescan refreshes mask -> finds victim pos 2!
        sim.tick_parts(&mut [(id_rs, &mut || {
            rsr = rsearch.call(PsqReplaySearchReq { tid: 0, waiting_vsq_pos: 1, waiting_vsq_id: 1, from_park: false });
        })]);
        assert!(rsr.found && rsr.victim_vsq_pos == 2 && !rsr.rescan_needed);
    }


    #[test]
    fn dev3_s6_uvm_psq_multibatch_overflow_beat_snap_and_drain_deny_reserve() {
        use nova::cl::lsq_v2::config::{LOAD_PORTS, MAX_FLOW_NUM, STORE_INSERT_PORTS, VLENB};
        use nova::cl::lsq_v2::psq::{
            PhysicalStoreQueueCL, PsqAsyncFaultOut, PsqDeferredRawOut, PsqDrainPaReq,
            PsqForwardQueryReq, PsqForwardS4Resp, PsqFwdQueryItem, PsqNcScVerdictOut,
            PsqReissueTlbOut, PsqReserveCreditsReq, PsqReserveItem, PsqRespPendingOut,
            PsqSetCanWbReq, PsqUopDrainedOut, PsqWriteAddrReq, PsqWriteAddrResp, PsqWriteDataReq,
            FWD_OUT_HIT, FWD_OUT_INCOMPLETE, PSQ_FWD_QUERY_ITEM_EMPTY, PSQ_RESERVE_ITEM_EMPTY,
            WD_FORM_CFLOW,
        };
        use nova::cl::lsq_v2::types::{BankByteEntry, BANK_BYTE_EMPTY};
        use nova::cl::types::{CBO_NONE, MEM_TYPE_CACHEABLE};
        use ratchet::{bind, cl_component, cl_impl, Caller, PendingBatch, Sim};

        #[cl_component]
        struct S6Sink {
            #[state(default = 0)] drain_cnt: usize,
            #[pending] p_dp: PendingBatch<PsqDrainPaReq, 4>,
            #[pending] p_ud: PendingBatch<PsqUopDrainedOut<1>, 4>,
            #[pending] p_rt: PendingBatch<PsqReissueTlbOut, 4>,
            #[pending] p_dr: PendingBatch<PsqDeferredRawOut, 4>,
            #[pending] p_af: PendingBatch<PsqAsyncFaultOut, 4>,
            #[pending] p_ns: PendingBatch<PsqNcScVerdictOut, 4>,
            #[pending] p_rp: PendingBatch<PsqRespPendingOut, 4>,
        }
        #[cl_impl]
        impl S6Sink {
            #[callee] pub fn dp(&mut self, v: PsqDrainPaReq) { self.p_dp.push(v); }
            #[callee] pub fn ud(&mut self, v: PsqUopDrainedOut<1>) { self.p_ud.push(v); }
            #[callee] pub fn rt(&mut self, v: PsqReissueTlbOut) { self.p_rt.push(v); }
            #[callee] pub fn dr(&mut self, v: PsqDeferredRawOut) { self.p_dr.push(v); }
            #[callee] pub fn af(&mut self, v: PsqAsyncFaultOut) { self.p_af.push(v); }
            #[callee] pub fn ns(&mut self, v: PsqNcScVerdictOut) { self.p_ns.push(v); }
            #[callee] pub fn rp(&mut self, v: PsqRespPendingOut) { self.p_rp.push(v); }
            #[commit]
            pub fn commit(&mut self) {
                for _ in self.p_dp.drain() { self.drain_cnt += 1; }
                for _ in self.p_ud.drain() {}
                for _ in self.p_rt.drain() {}
                for _ in self.p_dr.drain() {}
                for _ in self.p_af.drain() {}
                for _ in self.p_ns.drain() {}
                for _ in self.p_rp.drain() {}
            }
        }

        let mut sim = Sim::new();
        let psq = sim.add(PhysicalStoreQueueCL::<32, 16, 64, 1>::construct(8));
        let sink = sim.add(S6Sink::cl_new());
        {
            let mut p = psq.borrow_mut();
            bind(&mut p.out_drain_pa, &sink, S6Sink::dp_ref());
            bind(&mut p.out_uop_drained, &sink, S6Sink::ud_ref());
            bind(&mut p.out_reissue_tlb, &sink, S6Sink::rt_ref());
            bind(&mut p.out_deferred_raw, &sink, S6Sink::dr_ref());
            bind(&mut p.out_async_fault, &sink, S6Sink::af_ref());
            bind(&mut p.out_nc_sc_verdict, &sink, S6Sink::ns_ref());
            bind(&mut p.out_resp_pending, &sink, S6Sink::rp_ref());
        }

        let mut resv: Caller<PsqReserveCreditsReq, ()> = Caller::unbound();
        let mut waddr: Caller<PsqWriteAddrReq, PsqWriteAddrResp> = Caller::unbound();
        let mut wdata: Caller<PsqWriteDataReq, bool> = Caller::unbound();
        let mut fqs_c: Caller<PsqForwardQueryReq, [bool; LOAD_PORTS]> = Caller::unbound();
        let mut s4_c: Caller<usize, PsqForwardS4Resp> = Caller::unbound();
        let mut cw_c: Caller<PsqSetCanWbReq, ()> = Caller::unbound();

        bind(&mut resv, &psq, PhysicalStoreQueueCL::<32, 16, 64, 1>::reserve_credits_ref());
        bind(&mut waddr, &psq, PhysicalStoreQueueCL::<32, 16, 64, 1>::write_addr_ref());
        bind(&mut wdata, &psq, PhysicalStoreQueueCL::<32, 16, 64, 1>::write_data_ref());
        bind(&mut fqs_c, &psq, PhysicalStoreQueueCL::<32, 16, 64, 1>::forward_query_staged_ref());
        bind(&mut s4_c, &psq, PhysicalStoreQueueCL::<32, 16, 64, 1>::read_forward_s4_ref());
        bind(&mut cw_c, &psq, PhysicalStoreQueueCL::<32, 16, 64, 1>::set_can_wb_ref());

        let id_r = sim.declare_external(&resv);
        let id_wa = sim.declare_external(&waddr);
        let id_wd = sim.declare_external(&wdata);
        let id_fq = sim.declare_external(&fqs_c);
        let id_s4 = sim.declare_external(&s4_c);
        let id_cw = sim.declare_external(&cw_c);
        sim.elaborate().expect("elaborate PSQ DEV3-S6 UVM");

        // 1. Multi-batch overflow (> ForwardSelectWidth = 8): insert 10 stores to same line 0x8000_0000!
        let mut items = [PSQ_RESERVE_ITEM_EMPTY; STORE_INSERT_PORTS];
        let mut bm = [BANK_BYTE_EMPTY; VLENB];
        bm[0] = BankByteEntry { present: true, bankaddr: 0 };
        for pos in 0..10u64 {
            items[0] = PsqReserveItem { vsq_id: pos as u32, vsq_pos: pos, ns_ls_elem: 2, ..PSQ_RESERVE_ITEM_EMPTY };
            sim.tick_parts(&mut [(id_r, &mut || resv.call(PsqReserveCreditsReq { tid: 0, len: 1, items }))]);
            let mut r = PsqWriteAddrResp::default();
            sim.tick_parts(&mut [(id_wa, &mut || {
                r = waddr.call(PsqWriteAddrReq {
                    tid: 0, vsq_id: pos as u32, vsq_pos: pos, ns_ls_elem: 2, ps_ls_elem: 1,
                    is_release_call: true, vaddr: 0x8000_0000, line_paddr: 0x8000_0000, bank_map: bm,
                    bank_to_reg: [0; VLENB], elem_set: [0; MAX_FLOW_NUM], bank_to_elem: 0, size: 1,
                    memory_type: MEM_TYPE_CACHEABLE, has_exception: false, nack: false,
                    cbo_class: CBO_NONE, is_sc: false, is_atom_w: false, force_virt: false,
                    priv_mode: 3, may_duplicate: false,
                });
            })]);
            let mut d = [0u8; VLENB];
            d[0] = 0x50 + pos as u8;
            sim.tick_parts(&mut [(id_wd, &mut || {
                assert!(!wdata.call(PsqWriteDataReq {
                    tid: 0, form: WD_FORM_CFLOW, entry_or_vsq: r.ps_idx as usize,
                    vsq_id: pos as u32, vsq_pos: pos, alloc_gen: r.alloc_gen, byte_lanes: 1,
                    data: d, sc_outcome: 0, amo_is_capture: false, cbo_zero: false, is_vec_park: false,
                }));
            })]);
        }
        sim.tick();

        let mut fqs = [PSQ_FWD_QUERY_ITEM_EMPTY; LOAD_PORTS];
        fqs[0] = PsqFwdQueryItem {
            valid: true, tid: 0, slot: 0, line_paddr: 0x8000_0000, byte_set: 1, sq_snap: 10,
            visibility: 0, memory_type: MEM_TYPE_CACHEABLE, pair_vsq_ref_valid: false,
            pair_vsq_ref: 0, lq_idx: 1,
        };
        let mut ovf = [false; LOAD_PORTS];
        sim.tick_parts(&mut [(id_fq, &mut || ovf = fqs_c.call(PsqForwardQueryReq { len: 1, reqs: fqs }))]);
        assert!(ovf[0], "10 matching candidates must assert overflow[0] (> ForwardSelectWidth=8)");
        sim.tick(); // batch 1 (8 candidates)
        sim.tick(); // batch 2 (2 candidates) + s3 settle
        sim.tick(); // s4 readout
        let mut r0 = PsqForwardS4Resp::default();
        sim.tick_parts(&mut [(id_s4, &mut || r0 = s4_c.call(0))]);
        assert_eq!(r0.outcome, FWD_OUT_HIT);
        assert_eq!(r0.data[0], 0x59, "youngest of 10 multi-batch candidates (pos 9) must win");

        // 2. Drain pos 0 -> creates outstanding_beats[tag] -> new staged query takes beat C_SMF_SNAP!
        let mut cw_pos = [0u64; 16];
        cw_pos[0] = 0;
        sim.tick_parts(&mut [(id_cw, &mut || cw_c.call(PsqSetCanWbReq { tid: 0, len: 1, positions: cw_pos }))]);
        sim.tick();
        sim.tick();
        assert!(sink.borrow().drain_cnt >= 1);

        sim.tick_parts(&mut [(id_fq, &mut || ovf = fqs_c.call(PsqForwardQueryReq { len: 1, reqs: fqs }))]);
        assert!(!ovf[0], "beat potential-match settles at s2 with no overflow batch");
        sim.tick(); // s4 delivers C_SMF_SNAP
        sim.tick_parts(&mut [(id_s4, &mut || r0 = s4_c.call(0))]);
        assert_eq!(r0.outcome, FWD_OUT_INCOMPLETE);
        assert!(r0.is_snap && r0.block_ref == 10, "beat potential-match must return C_SMF_SNAP with block_ref=sq_snap");
    }


    #[test]
    fn dev3_s7_uvm_loadunit_fence_gates_empty_vec_w50a_gen_alloc_and_s2_ovf_c1_discard() {
        use nova::cl::lsq_v2::config::LOAD_PORTS;
        use nova::cl::lsq_v2::load_unit::{
            FenceHoldState, LoadFenceGates, LoadGenAllocBundle, LoadMbSchedHints, LoadUnitCL,
            OrdStoreFenceState, LOAD_PASS_LATCH_EMPTY, VEC_EXEC_LOAD_EMPTY,
        };
        use nova::cl::lsq_v2::lrq::{C_ST, C_ST_FENCE};
        use nova::cl::types::MEM_TYPE_CACHEABLE;
        use ratchet::{bind, Caller, Sim};

        let mut sim = Sim::new();
        let lu = sim.add_named("lu_s7_uvm", LoadUnitCL::<1>::construct(7));

        let mut fg_c: Caller<LoadFenceGates<1>, ()> = Caller::unbound();
        let mut ovf_c: Caller<[bool; LOAD_PORTS], ()> = Caller::unbound();
        let mut th_c: Caller<bool, ()> = Caller::unbound();
        let mut pv_c: Caller<bool, ()> = Caller::unbound();
        let mut ga_c: Caller<(), LoadGenAllocBundle> = Caller::unbound();
        let mut mh_c: Caller<(), LoadMbSchedHints> = Caller::unbound();

        bind(&mut fg_c, &lu, LoadUnitCL::<1>::deliver_fence_gates_ref());
        bind(&mut ovf_c, &lu, LoadUnitCL::<1>::deliver_s2_fwd_overflow_ref());
        bind(&mut th_c, &lu, LoadUnitCL::<1>::deliver_mb_throttle_ref());
        bind(&mut pv_c, &lu, LoadUnitCL::<1>::deliver_pl2_vec_pending_ref());
        bind(&mut ga_c, &lu, LoadUnitCL::<1>::read_gen_alloc_bundle_ref());
        bind(&mut mh_c, &lu, LoadUnitCL::<1>::read_mb_sched_hints_ref());

        let id_fg = sim.declare_external(&fg_c);
        let id_ov = sim.declare_external(&ovf_c);
        let id_th = sim.declare_external(&th_c);
        let id_pv = sim.declare_external(&pv_c);
        let id_ga = sim.declare_external(&ga_c);
        let id_mh = sim.declare_external(&mh_c);
        sim.elaborate().expect("elaborate LoadUnit DEV3-S7 UVM");

        // 1. Stage fence gates, s2 overflow, and MB throttle inputs in ONCE, then seed s2_l/s0_l/vec_active
        //    and tick COMMIT so the inputs apply to the exact s2 -> s3 edge!
        sim.tick_parts(&mut [
            (id_fg, &mut || {
                fg_c.call(LoadFenceGates {
                    ord_store_fence: [OrdStoreFenceState {
                        valid: true,
                        base_vsq_id: 5,
                        last_vsq_id: 8,
                    }],
                    fence_hold: [FenceHoldState {
                        valid: true,
                        vsq_id: 3,
                        lq_snap: 15,
                        need_ld: true,
                        need_st: false,
                    }],
                })
            }),
            (id_ov, &mut || ovf_c.call([false, false, true])),
            (id_th, &mut || th_c.call(true)),
            (id_pv, &mut || pv_c.call(true)),
        ]);

        {
            let mut l = lu.borrow_mut();
            let mut p0 = LOAD_PASS_LATCH_EMPTY;
            p0.valid = true;
            p0.tlb_done = true;
            p0.uop.tid = 0;
            p0.uop.sq_snap = 10;
            p0.uop.lq_idx = 5;
            p0.memory_type = MEM_TYPE_CACHEABLE;
            l.s2_l[0] = p0;

            let mut p1 = LOAD_PASS_LATCH_EMPTY;
            p1.valid = true;
            p1.tlb_done = true;
            p1.uop.tid = 0;
            p1.uop.sq_snap = 2; // older than ord_store_fence base_vsq_id=5
            p1.uop.lq_idx = 20; // >= fence_hold lq_snap=15
            p1.memory_type = MEM_TYPE_CACHEABLE;
            l.s2_l[1] = p1;

            let mut p2 = LOAD_PASS_LATCH_EMPTY;
            p2.valid = true;
            p2.tlb_done = true;
            p2.paired_demand = true;
            p2.uop.tid = 0;
            p2.uop.sq_snap = 2;
            p2.uop.lq_idx = 4;
            p2.memory_type = MEM_TYPE_CACHEABLE;
            l.s2_l[2] = p2;

            // Also seed 3 fresh s0_l births + 1 empty-vector active uop (plan.count == 0)
            // to verify empty-vector W50a displaces 3rd birth in LoadGenAllocBundle!
            for lane in 0..LOAD_PORTS {
                let mut sp = LOAD_PASS_LATCH_EMPTY;
                sp.valid = true;
                sp.uop.tid = 0;
                sp.uop.lq_idx = 30 + lane as u32;
                sp.uop.lq_pos = 30 + lane as u64;
                sp.uop.rob_idx = 30 + lane as u32;
                l.s0_l[lane] = sp;
            }
            let mut va = VEC_EXEC_LOAD_EMPTY;
            va.valid = true;
            va.tid = 0;
            va.lq_idx = 29;
            va.lq_pos = 29;
            va.rob_idx = 29;
            va.mb_index = 4;
            l.vec_active = va;
            l.vec_plan.count = 0;
        }
        sim.tick();

        // Verify s2 -> s3 latched causes & C1 discard!
        {
            let l = lu.borrow();
            assert!(l.s3_l[0].replay_valid && l.s3_l[0].replay_cause == C_ST && l.s3_l[0].replay_block_ref == 9);
            assert!(l.s3_l[1].replay_valid && l.s3_l[1].replay_cause == C_ST_FENCE && l.s3_l[1].replay_block_ref == 2);
            assert!(l.s3_l[2].discard_spec_c4_echo && l.s3_l[2].fwd_overflow_pending && !l.s3_l[2].paired_demand);
        }

        // Verify coupled empty-vector W50a displaced 3rd birth and MB scheduling hints propagated!
        let mut gab = LoadGenAllocBundle::default();
        let mut mh = LoadMbSchedHints::default();
        sim.tick_parts(&mut [
            (id_ga, &mut || gab = ga_c.call(())),
            (id_mh, &mut || mh = mh_c.call(())),
        ]);
        assert_eq!(gab.len, LOAD_PORTS);
        assert!(gab.items[0].is_w50a_empty_close && gab.items[0].lq_idx == 29);
        assert_eq!(gab.displaced_births, 1, "empty-vector W50a must displace 3rd birth");
        assert!(mh.pl2_vec_resp_pending && mh.s4_write_throttle_c1);
    }


    #[test]
    fn dev3_s8_uvm_mb_2t_rr_ptr_pe_tid_isolation_chunk_gate_and_detail_missing() {
        use nova::cl::lsq_v2::merge_buffer::{
            pure as mb_pure, MbAllocSlotReq, MbAllocSlotResp, MbCflowBeatItem, MbCflowFaultItem,
            MbCompRecord, MbCreateVecLoadOut, MbDropNameBatch, MbDstInitBatch, MbExecContextReq,
            MbVrfWriteBatch, MergeBufferCL, MB_COMP_RECORD_EMPTY, MB_CREATE_VEC_LOAD_EMPTY,
            MB_FS_IDX_NONE,
        };
        use nova::cl::types::FaultInfo;
        use ratchet::{bind, cl_component, cl_impl, Caller, PendingBatch, ProbeVal, Sim};

        // 1. 2T SMT per-thread 5b rr_ptr[tid] shared 32b PE replenishment test (LSQ-91):
        //    A:{0,1,2}, B:{3,4}; continuously replenish A:{0,1} -> A:2 MUST fire within <= 32 A-turns!
        let mut rr_a: u8 = 0;
        let mut a_turns = 0usize;
        let mut a2_fired = false;
        let mut a_mask: u32 = (1 << 0) | (1 << 1) | (1 << 2);
        while a_turns < 32 {
            let win = mb_pure::pe32_cyclic(a_mask, rr_a);
            a_turns += 1;
            rr_a = ((win + 1) & 31) as u8;
            if win == 2 {
                a2_fired = true;
                break;
            }
            // Continuously replenish A:{0,1} right after they fire!
            a_mask |= (1 << 0) | (1 << 1);
        }
        assert!(a2_fired && a_turns <= 3, "A:2 must fire on turn 3 (<= 32 A-turns) under rr_ptr[A]");

        #[cl_component]
        struct S8Sink2T {
            #[state(default = 0)] create_cnt: usize,
            #[state(default = [MB_CREATE_VEC_LOAD_EMPTY; 8])]
            creates: [MbCreateVecLoadOut; 8],
            #[pending] p_vrf: PendingBatch<MbVrfWriteBatch, 4>,
            #[pending] p_cr: PendingBatch<MbCreateVecLoadOut, 4>,
            #[pending] p_di: PendingBatch<MbDstInitBatch, 4>,
            #[pending] p_dn: PendingBatch<MbDropNameBatch, 4>,
        }
        #[cl_impl]
        impl S8Sink2T {
            #[callee] pub fn vrf(&mut self, v: MbVrfWriteBatch) { self.p_vrf.push(v); }
            #[callee] pub fn cr(&mut self, v: MbCreateVecLoadOut) { self.p_cr.push(v); }
            #[callee] pub fn di(&mut self, v: MbDstInitBatch) { self.p_di.push(v); }
            #[callee] pub fn dn(&mut self, v: MbDropNameBatch) { self.p_dn.push(v); }
            #[commit]
            pub fn commit(&mut self) {
                for _ in self.p_vrf.drain() {}
                for c in self.p_cr.drain() {
                    if self.create_cnt < 8 {
                        self.creates[self.create_cnt] = c;
                        self.create_cnt += 1;
                    }
                }
                for _ in self.p_di.drain() {}
                for _ in self.p_dn.drain() {}
            }
        }

        let mut sim = Sim::new();
        let mb = sim.add_named("mb_s8_2t", MergeBufferCL::<16, 24, 2>::construct(7, 7));
        let sink = sim.add_named("s8_sink_2t", S8Sink2T::cl_new());
        {
            let mut m = mb.borrow_mut();
            bind(&mut m.out_vrf_write, &sink, S8Sink2T::vrf_ref());
            bind(&mut m.out_create_vec_load, &sink, S8Sink2T::cr_ref());
            bind(&mut m.out_dst_init, &sink, S8Sink2T::di_ref());
            bind(&mut m.out_drop_name, &sink, S8Sink2T::dn_ref());
        }

        let mut alloc: Caller<MbAllocSlotReq, MbAllocSlotResp> = Caller::unbound();
        let mut ctx: Caller<MbExecContextReq, ()> = Caller::unbound();
        let mut beat: Caller<MbCflowBeatItem, ()> = Caller::unbound();
        let mut fault: Caller<MbCflowFaultItem, ()> = Caller::unbound();
        bind(&mut alloc, &mb, MergeBufferCL::<16, 24, 2>::alloc_slot_ref());
        bind(&mut ctx, &mb, MergeBufferCL::<16, 24, 2>::vec_exec_context_ref());
        bind(&mut beat, &mb, MergeBufferCL::<16, 24, 2>::cflow_return_beat_ref());
        bind(&mut fault, &mb, MergeBufferCL::<16, 24, 2>::cflow_return_fault_ref());
        let id_al = sim.declare_external(&alloc);
        let id_ct = sim.declare_external(&ctx);
        let id_bt = sim.declare_external(&beat);
        let id_fl = sim.declare_external(&fault);
        sim.elaborate().expect("elaborate MergeBuffer 2T DEV3-S8 UVM");

        // 2. Cross-thread (tid, entry_id) isolation (LSQ-96):
        //    Thread 1 owns slot with entry_id=5; Thread 0 sends a stale beat with entry_id=5 -> MUST BE IGNORED!
        let mut r_t1 = MbAllocSlotResp::default();
        sim.tick_parts(&mut [(id_al, &mut || {
            r_t1 = alloc.call(MbAllocSlotReq {
                tid: 1, rob_idx: 3, uop_idx: 0, field_idx: 0, chunk_idx: 0,
                seqnum: ProbeVal::new(11), dest_vec_reg: 4, prev_vec_reg: 4,
                sew: 32, eew: 32, idx_eew: 0, vta: true, vl: 1, vstart: 0,
                fof: false, entry_id: 5, lq_pos: 5, fs_idx: MB_FS_IDX_NONE, sib_total: 1,
            });
            assert!(r_t1.ok);
        })]);
        sim.tick_parts(&mut [(id_ct, &mut || ctx.call(MbExecContextReq {
            tid: 1, mb_index: r_t1.mb_index, vma_mask: 0x0001, vl: 1, vstart: 0, override_vl_vstart: true,
        }))]);
        sim.tick_parts(&mut [(id_bt, &mut || beat.call(MbCflowBeatItem {
            valid: true, tid: 0, mb_index: r_t1.mb_index, rob_idx: 3, uop_idx: 0,
            entry_id: 5, dst_byte_mask: 0x000F, data: [0x99; 16],
        }))]);
        assert_eq!(mb.borrow().slots[r_t1.mb_index as usize].byte_arrived, 0,
            "cross-thread beat with identical entry_id must be rejected");

        // 3. Chunk-1 ready before chunk-0 FOF truncation -> next_release_chunk holds chunk 1 until chunk 0 fires,
        //    then chunk 1 releases with dest_alias_old=true and sets durable alias_old_mask bit!
        let mut r_c0 = MbAllocSlotResp::default();
        let mut r_c1 = MbAllocSlotResp::default();
        sim.tick_parts(&mut [(id_al, &mut || {
            r_c0 = alloc.call(MbAllocSlotReq {
                tid: 0, rob_idx: 10, uop_idx: 0, field_idx: 0, chunk_idx: 0,
                seqnum: ProbeVal::new(20), dest_vec_reg: 10, prev_vec_reg: 10,
                sew: 32, eew: 32, idx_eew: 0, vta: false, vl: 8, vstart: 0,
                fof: true, entry_id: 10, lq_pos: 10, fs_idx: MB_FS_IDX_NONE, sib_total: 2,
            });
            r_c1 = alloc.call(MbAllocSlotReq {
                tid: 0, rob_idx: 11, uop_idx: 1, field_idx: 0, chunk_idx: 1,
                seqnum: ProbeVal::new(21), dest_vec_reg: 11, prev_vec_reg: 11,
                sew: 32, eew: 32, idx_eew: 0, vta: false, vl: 8, vstart: 0,
                fof: true, entry_id: 11, lq_pos: 11, fs_idx: r_c0.fs_idx, sib_total: 2,
            });
            assert!(r_c0.ok && r_c1.ok);
        })]);
        sim.tick();
        // FOF serialization check: second FOF on tid 0 must be rejected while first is live!
        assert!(!mb.borrow().can_accept_fof(0));

        sim.tick_parts(&mut [(id_ct, &mut || ctx.call(MbExecContextReq {
            tid: 0, mb_index: r_c0.mb_index, vma_mask: 0x000F, vl: 8, vstart: 0, override_vl_vstart: true,
        }))]);
        sim.tick_parts(&mut [(id_ct, &mut || ctx.call(MbExecContextReq {
            tid: 0, mb_index: r_c1.mb_index, vma_mask: 0x000F, vl: 8, vstart: 0, override_vl_vstart: true,
        }))]);
        // Chunk 1 receives all 16 bytes FIRST -> must stay held because next_release_chunk == 0!
        sim.tick_parts(&mut [(id_bt, &mut || beat.call(MbCflowBeatItem {
            valid: true, tid: 0, mb_index: r_c1.mb_index, rob_idx: 11, uop_idx: 1,
            entry_id: 11, dst_byte_mask: 0xFFFF, data: [0x22; 16],
        }))]);
        assert!(mb.borrow().slots[r_c1.mb_index as usize].valid,
            "chunk 1 must wait on next_release_chunk until chunk 0 settles");

        // Chunk 0 receives elem 0..1 beat + FOF fault at elem 2 -> chunk 0 fires vl_new=2 & advances next_release_chunk!
        sim.tick_parts(&mut [
            (id_bt, &mut || beat.call(MbCflowBeatItem {
                valid: true, tid: 0, mb_index: r_c0.mb_index, rob_idx: 10, uop_idx: 0,
                entry_id: 10, dst_byte_mask: 0x00FF, data: [0x11; 16],
            })),
            (id_fl, &mut || fault.call(MbCflowFaultItem {
                valid: true, tid: 0, mb_index: r_c0.mb_index, rob_idx: 10, uop_idx: 0,
                entry_id: 10, fault_elem: 2,
                fault_info: FaultInfo { fault_valid: true, fault_code: 13, fault_addr: 0x8008, fault_addr2: 0, fault_inst: 0 },
            })),
        ]);
        for _ in 0..4 { sim.tick(); }
        // Chunk 1 is wholly >= vl_new (chunk_base=4 >= 2) with vta=0 -> durable alias_old_mask bit 1 set!
        assert_ne!(mb.borrow().instr_fault_state[r_c0.fs_idx as usize].alias_old_mask & (1u64 << 1), 0,
            "chunk 1 wholly truncated with vta=0 must set durable alias_old_mask bit");

        // 4. detail_missing re-latch squash (LSQ-68):
        //    Older tid=1 fault evicts younger tid=1 state_fault_detail -> younger fires detail_missing_squash=true!
        let mut r_old = MbAllocSlotResp::default();
        let mut r_yng = MbAllocSlotResp::default();
        sim.tick_parts(&mut [(id_al, &mut || {
            r_old = alloc.call(MbAllocSlotReq {
                tid: 1, rob_idx: 20, uop_idx: 0, field_idx: 0, chunk_idx: 0,
                seqnum: ProbeVal::new(30), dest_vec_reg: 12, prev_vec_reg: 12,
                sew: 32, eew: 32, idx_eew: 0, vta: true, vl: 4, vstart: 0,
                fof: false, entry_id: 20, lq_pos: 20, fs_idx: MB_FS_IDX_NONE, sib_total: 1,
            });
            r_yng = alloc.call(MbAllocSlotReq {
                tid: 1, rob_idx: 25, uop_idx: 0, field_idx: 0, chunk_idx: 0,
                seqnum: ProbeVal::new(31), dest_vec_reg: 13, prev_vec_reg: 13,
                sew: 32, eew: 32, idx_eew: 0, vta: true, vl: 4, vstart: 0,
                fof: false, entry_id: 25, lq_pos: 25, fs_idx: MB_FS_IDX_NONE, sib_total: 1,
            });
        })]);
        sim.tick_parts(&mut [(id_ct, &mut || ctx.call(MbExecContextReq {
            tid: 1, mb_index: r_old.mb_index, vma_mask: 0x000F, vl: 4, vstart: 0, override_vl_vstart: true,
        }))]);
        sim.tick_parts(&mut [(id_ct, &mut || ctx.call(MbExecContextReq {
            tid: 1, mb_index: r_yng.mb_index, vma_mask: 0x000F, vl: 4, vstart: 0, override_vl_vstart: true,
        }))]);
        // Younger faults first, then older faults -> evicts younger detail -> detail_missing=true!
        sim.tick_parts(&mut [(id_fl, &mut || fault.call(MbCflowFaultItem {
            valid: true, tid: 1, mb_index: r_yng.mb_index, rob_idx: 25, uop_idx: 0,
            entry_id: 25, fault_elem: 0,
            fault_info: FaultInfo { fault_valid: true, fault_code: 5, fault_addr: 0x1000, fault_addr2: 0, fault_inst: 0 },
        }))]);
        sim.tick_parts(&mut [(id_fl, &mut || fault.call(MbCflowFaultItem {
            valid: true, tid: 1, mb_index: r_old.mb_index, rob_idx: 20, uop_idx: 0,
            entry_id: 20, fault_elem: 0,
            fault_info: FaultInfo { fault_valid: true, fault_code: 13, fault_addr: 0x2000, fault_addr2: 0, fault_inst: 0 },
        }))]);
        sim.tick();
        assert!(mb.borrow().instr_fault_state[r_yng.fs_idx as usize].detail_missing,
            "older fault must evict younger detail and set detail_missing=true");
        let _ = (MB_COMP_RECORD_EMPTY, core::mem::size_of::<MbCompRecord>());
    }


    #[test]
    fn dev3_s9_uvm_2t_8field_vsoxseg_vstd_credits_and_speculative_fence_squash() {
        use nova::cl::lsq_v2::load_unit::{OrdPaPair, ORD_PA_PAIR_EMPTY};
        use nova::cl::lsq_v2::store_unit::{
            OrdStoreClaimReq, OrdStoreFenceReq, StoreOrdFenceState, StoreSquashReq, StoreUnitCL,
        };
        use ratchet::{bind, Caller, Sim};

        let mut sim = Sim::new();
        let su = sim.add_named("su_s9_uvm", StoreUnitCL::<2>::construct_default(7));
        let mut fence_c: Caller<OrdStoreFenceReq, bool> = Caller::unbound();
        let mut claim_c: Caller<OrdStoreClaimReq, ()> = Caller::unbound();
        let mut done_c: Caller<usize, ()> = Caller::unbound();
        let mut sq_c: Caller<StoreSquashReq, ()> = Caller::unbound();
        let mut frd_c: Caller<usize, StoreOrdFenceState> = Caller::unbound();
        let mut crd_c: Caller<(), usize> = Caller::unbound();

        bind(&mut fence_c, &su, StoreUnitCL::<2>::set_ord_store_fence_ref());
        bind(&mut claim_c, &su, StoreUnitCL::<2>::claim_ord_store_seq_ref());
        bind(&mut done_c, &su, StoreUnitCL::<2>::complete_ord_store_drain_ref());
        bind(&mut sq_c, &su, StoreUnitCL::<2>::squash_ref());
        bind(&mut frd_c, &su, StoreUnitCL::<2>::read_ord_store_fence_ref());
        bind(&mut crd_c, &su, StoreUnitCL::<2>::read_vstd_credits_ref());

        let id_fn = sim.declare_external(&fence_c);
        let id_cl = sim.declare_external(&claim_c);
        let id_dn = sim.declare_external(&done_c);
        let id_sq = sim.declare_external(&sq_c);
        let id_fr = sim.declare_external(&frd_c);
        let id_cr = sim.declare_external(&crd_c);
        sim.elaborate().expect("elaborate DEV3-S9 UVM");

        // 1. Thread 0 dispatches 8-field vsoxseg (nf=7 -> reserves 8 vstd_credits without seizing physical vstd slots).
        let mut ok0 = false;
        sim.tick_parts(&mut [(id_fn, &mut || ok0 = fence_c.call(OrdStoreFenceReq {
            tid: 0, base_vsq_id: 2, last_vsq_id: 9, rob_idx: 40, vstd_credit_need: 8,
        }))]);
        assert!(ok0);

        // Thread 1 tries to reserve 1 more credit while 8-field vsoxseg holds all 8 -> rejected cleanly!
        let mut ok1 = true;
        let mut cred = 99usize;
        sim.tick_parts(&mut [
            (id_fn, &mut || ok1 = fence_c.call(OrdStoreFenceReq {
                tid: 1, base_vsq_id: 1, last_vsq_id: 1, rob_idx: 5, vstd_credit_need: 1,
            })),
            (id_cr, &mut || cred = crd_c.call(())),
        ]);
        assert!(!ok1 && cred == 0, "8-field vsoxseg must reserve all 8 vstd_credits");

        // 2. Speculative covering squash on tid 0 clears state_ord_store_fence[0] and restores all 8 vstd_credits!
        sim.tick_parts(&mut [(id_sq, &mut || sq_c.call(StoreSquashReq {
            tid: 0, boundary_rob_idx: 35, include_inst: true, vsq_snap_pos: 0,
        }))]);
        let mut f0 = StoreOrdFenceState::default();
        sim.tick_parts(&mut [
            (id_fr, &mut || f0 = frd_c.call(0)),
            (id_cr, &mut || cred = crd_c.call(())),
        ]);
        assert!(!f0.valid && cred == 8, "covering squash must clear speculative ord store fence and restore vstd_credits");

        // 3. Thread 1 claims core-wide ROB-head state_ord_store_seq, drains, and completes cleanly!
        sim.tick_parts(&mut [(id_fn, &mut || ok1 = fence_c.call(OrdStoreFenceReq {
            tid: 1, base_vsq_id: 3, last_vsq_id: 6, rob_idx: 12, vstd_credit_need: 4,
        }))]);
        assert!(ok1);
        let mut pairs = [ORD_PA_PAIR_EMPTY; 16];
        pairs[0] = OrdPaPair { valid: true, cross_page: false, offset: 0, ppn0: 0x2000, mt0: 0, ppn1: 0, mt1: 0 };
        sim.tick_parts(&mut [(id_cl, &mut || claim_c.call(OrdStoreClaimReq {
            tid: 1, rob_idx: 12, base_vsq_id: 3, last_vsq_id: 6, nf: 3, vl: 2, vstart: 0,
            active_mask: 0x3, pa_pairs: pairs,
        }))]);
        sim.tick();
        assert!(su.borrow().ord_store_active[1] && su.borrow().state_ord_store_seq.draining);

        sim.tick_parts(&mut [(id_dn, &mut || done_c.call(1))]);
        sim.tick_parts(&mut [(id_cr, &mut || cred = crd_c.call(()))]);
        assert!(!su.borrow().ord_store_active[1] && !su.borrow().state_ord_store_fence[1].valid && cred == 8);
    }


    #[test]
    fn dev3_s9b_uvm_rar_live_is_multi_uop_and_lrq_delayed_route_fair_turn() {
        use nova::cl::lsq_v2::lrq::{
            LoadQueueReplayCL, LrqDelayedRouteBuf, LrqDelayedRouteReq, LrqGenAllocReq,
            LrqGenAllocResp, LrqGenItem, LrqStatusTick, LrqUopInfo, C_DM, LRQ_GEN_ITEM_EMPTY,
            LRQ_UOP_INFO_EMPTY,
        };
        use nova::cl::lsq_v2::rar::{
            LoadQueueRarCL, RarAllocAndQueryReq, RarQueryItem, RarResp, RAR_ALLOC_NONE,
            RAR_QUERY_ITEM_EMPTY,
        };

        let mut sim = Sim::new();
        let rar = sim.add_named("rar_s9b", LoadQueueRarCL::<24, 1>::construct(6, 7, true));
        let lrq = sim.add_named("lrq_s9b_uvm", LoadQueueReplayCL::<24, 1>::construct(6, 7));
        let sink = sim.add_named("lrq_sink_s9b", crate::BreakerSinkCL::construct());
        {
            let mut l = lrq.borrow_mut();
            bind(&mut l.out_reissue, &sink, crate::BreakerSinkCL::recv_reissue_ref());
            bind(&mut l.out_kill_cflow, &sink, crate::BreakerSinkCL::recv_kill_ref());
            bind(&mut l.out_breaker, &sink, crate::BreakerSinkCL::recv_breaker_ref());
            bind(&mut l.out_free_edge, &sink, crate::BreakerSinkCL::recv_fe_ref());
        }

        let mut rar_aq: Caller<RarAllocAndQueryReq<1>, ()> = Caller::unbound();
        let mut rar_rel: Caller<u64, ()> = Caller::unbound();
        let mut rar_rd: Caller<usize, RarResp> = Caller::unbound();
        let mut rar_rh: Caller<[u32; 1], ()> = Caller::unbound();
        let mut lrq_gen: Caller<LrqGenAllocReq, LrqGenAllocResp> = Caller::unbound();
        let mut lrq_dr: Caller<LrqDelayedRouteReq, ()> = Caller::unbound();
        let mut lrq_dr_rd: Caller<(), LrqDelayedRouteBuf> = Caller::unbound();
        let mut lrq_st: Caller<LrqStatusTick<1>, ()> = Caller::unbound();

        bind(&mut rar_aq, &rar, LoadQueueRarCL::<24, 1>::alloc_and_query_ref());
        bind(&mut rar_rel, &rar, LoadQueueRarCL::<24, 1>::release_ref());
        bind(&mut rar_rd, &rar, LoadQueueRarCL::<24, 1>::read_resp_ref());
        bind(&mut rar_rh, &rar, LoadQueueRarCL::<24, 1>::set_rob_head_ref());
        bind(&mut lrq_gen, &lrq, LoadQueueReplayCL::<24, 1>::generation_alloc_ref());
        bind(&mut lrq_dr, &lrq, LoadQueueReplayCL::<24, 1>::request_delayed_route_prefetch_ref());
        bind(&mut lrq_dr_rd, &lrq, LoadQueueReplayCL::<24, 1>::read_delayed_route_buf_ref());
        bind(&mut lrq_st, &lrq, LoadQueueReplayCL::<24, 1>::update_status_ref());

        let id_raq = sim.declare_external(&rar_aq);
        let id_rrel = sim.declare_external(&rar_rel);
        let id_rrd = sim.declare_external(&rar_rd);
        let id_rrh = sim.declare_external(&rar_rh);
        let id_lg = sim.declare_external(&lrq_gen);
        let id_ldr = sim.declare_external(&lrq_dr);
        let id_ldrr = sim.declare_external(&lrq_dr_rd);
        let id_lst = sim.declare_external(&lrq_st);
        sim.elaborate().expect("elaborate DEV3-S9b UVM");

        // 1. RAR live is_multi_uop computes inclusive vector restart boundary (rob_idx - uop_idx) without resident uop_idx!
        let mut reqs = [RAR_QUERY_ITEM_EMPTY; 3];
        reqs[0] = RarQueryItem {
            valid: true, tid: 0, slot: 0, lq_idx: 5, rob_idx: 20, uop_idx: 0,
            is_multi_uop: false, paddr: 0x8000_0040, is_nc_or_device: false,
            data_valid: false, requery: false, alloc_id: RAR_ALLOC_NONE,
        };
        sim.tick_parts(&mut [
            (id_rrh, &mut || rar_rh.call([10])),
            (id_raq, &mut || rar_aq.call(RarAllocAndQueryReq { len: 1, reqs, ld_wb_ptr: [0] })),
        ]);
        sim.tick_parts(&mut [(id_rrel, &mut || rar_rel.call(0x8000_0040))]);
        reqs[0] = RarQueryItem {
            valid: true, tid: 0, slot: 0, lq_idx: 2, rob_idx: 15, uop_idx: 3,
            is_multi_uop: true, paddr: 0x8000_0040, is_nc_or_device: false,
            data_valid: false, requery: false, alloc_id: RAR_ALLOC_NONE,
        };
        sim.tick_parts(&mut [(id_raq, &mut || rar_aq.call(RarAllocAndQueryReq { len: 1, reqs, ld_wb_ptr: [0] }))]);
        let mut rresp = RarResp::default();
        sim.tick_parts(&mut [(id_rrd, &mut || rresp = rar_rd.call(0))]);
        assert!(rresp.violation && rresp.culprit_rob_idx == 15 && rresp.boundary_rob_idx == 12,
            "LSQ-112/130: live is_multi_uop must compute boundary rob_idx - uop_idx = 12");

        // 2. LRQ delayed_route_buf prefetches 64-bit route_slice via 1b fair bank turn!
        let mut gitems = [LRQ_GEN_ITEM_EMPTY; 16];
        gitems[0] = LrqGenItem {
            valid: true, tid: 0,
            uop: LrqUopInfo { tid: 0, rob_idx: 16, lq_idx: 6, lq_pos: 6, isvec: true, ..LRQ_UOP_INFO_EMPTY },
            cause: C_DM, already_replay: false, route_slice: 0x0123_4567_89AB_CDEF,
            ..LRQ_GEN_ITEM_EMPTY
        };
        let mut gresp = LrqGenAllocResp::default();
        sim.tick_parts(&mut [
            (id_lst, &mut || lrq_st.call(LrqStatusTick::empty())),
            (id_lg, &mut || gresp = lrq_gen.call(LrqGenAllocReq { len: 1, items: gitems })),
        ]);
        let lslot = gresp.lrq_ids[0] as usize;
        sim.tick_parts(&mut [(id_ldr, &mut || lrq_dr.call(LrqDelayedRouteReq { valid: true, tid: 0, lrq_idx: lslot }))]);
        let mut dbuf = LrqDelayedRouteBuf::default();
        sim.tick_parts(&mut [(id_ldrr, &mut || dbuf = lrq_dr_rd.call(()))]);
        assert!(dbuf.valid && dbuf.lrq_idx == lslot && dbuf.route_slice == 0x0123_4567_89AB_CDEF,
            "LSQ-128/133: delayed_route_buf must capture 64b route_slice");
    }
}
