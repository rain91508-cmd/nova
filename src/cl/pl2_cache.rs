//! PL2CacheCL: private write-back L2 cache (D-side), converted from
//! `pl2_cache_cl.py` (`PL2_Block_Spec.md`, ADR 0044 / ADR 0045).
//!
//! Architecture & invariants:
//! - Address space (spec 0/1.5/2.1): the line key is the
//!   aligned PA plus the CHI NS space (0 Secure, 1
//!   Non-secure). Ports carry `space` beside a clean PA;
//!   internally the space folds into the key form above
//!   PAWidth so tag/MSHR/victim/snoop comparisons are
//!   full-key. NC classification passes the real space to
//!   the endpoint map. No local producer presents
//!   Non-secure yet (no spec source names one); carriage
//!   and matching are live for inbound NS snoops and any
//!   producer that presents space 1.
//! - Organization (spec 2.1/7.1): `NUM_CLUSTERS` x `NUM_BANKS`
//!   banks, `SETS_PER_BANK` sets per bank, `NUM_SUBBANKS` tag
//!   subbanks of `TAG_ROWS` rows. Tag/metadata RAMs are
//!   [cluster][bank][subbank][tag row][way]; data is one RAM
//!   per way and 16 B sector, [cluster][bank][set][way]
//!   [sector]. The flat set index keeps its legacy value
//!   (`cluster + C * (bank + K * set)`), so tags, MSHR/delta
//!   indices and timing are unchanged. Mapped/scalar hit
//!   capture and masked merge enable only the selected
//!   sectors; full-line reads/writes (install, refill push,
//!   victim/maintenance/warm-shutdown capture) enable every
//!   sector. Enables are counted in the debug probe counters
//!   `state_sector_rd_en` / `state_sector_wr_en`.
//! - Sole owner of D-side miss tracking (MSHRs), dirty state (`state_dirty`),
//!   writeback buffer (`state_wb_buf`), NC/IO one-shot slots (`state_nc_slot`),
//!   and L1D refill-push upsert queue (`state_push_q`).
//! - ADR-0045 masked drain writes (`line_mask != 0`) are fire-and-forget:
//!   * Hit: byte-merge masked bytes + set dirty + PLRU touch (no response, no push).
//!   * Full-mask miss (`line_mask == !0u64`): zero-fetch overwrite straight to
//!     `ST_FILL_DONE` (R3 generalized ZERO form).
//!   * Partial-mask miss: allocates/coalesces a `CLS_STORE` MSHR whose masked
//!     payloads merge in arrival order at install (I3/I5).
//! - Cacheable load hits respond at `accept_cycle + L2_LAT` (I7) and enqueue a
//!   refresh push if `want_refill` (R2 backpressure if push queue is full).
//! - Dual-trigger CBO maintenance (store-channel + `cache_ctrl_cmd`): P8 push
//!   suppression, local valid/dirty clear, dirty writeback capture, and
//!   completion gated on writeback completion when dirty. Maintenance is
//!   backpressured while a same-line MSHR or writeback is live, so an ack
//!   cannot precede a fill/install or dirty copy that would undo it.
//! - Functional-contradiction fixes within the legacy structure: NC/device
//!   transfers are exact (never widened to a line; a scattered normal-NC
//!   bank-map beat is sequenced as exact byte transfers, a scattered
//!   device/exclusive beat faults before issue); a `mem_id` is never reused
//!   while outstanding (issue stalls if the ID cycle is exhausted); a full
//!   waiter list backpressures instead of allocating a second same-line
//!   MSHR; a hit is accepted only with a reserved response token; and a
//!   zero-mask cacheable scalar/`CBO.ZERO` store completes with a store
//!   response instead of wedging the store channel.
//! - Waiter merging (spec 2.3/3.3/3.10/7.2): one transaction
//!   entry per key (the MSHR table is the flattened per-bank
//!   pool; the local phase of spec 3.10 is a stored per-entry
//!   field, `MSHREntry::phase`, distinct from the fill-data
//!   substate `state`). Compatible same-line demand merges as
//!   waiters on the live entry in SELECT/READY/ACTIVE --
//!   load/IC/MMU/A-D reads
//!   and hint promotion on a load acquisition, drains and
//!   ordered stores on a store acquisition -- preserving each
//!   waiter's source, identity, order, selection and
//!   destination, answered exactly once (`resp_issued` is the
//!   result credit). Incompatible demand (a stronger-permission
//!   store against a load acquisition, a load against a store
//!   acquisition, any demand against a settling entry, an
//!   ordered device operation) never joins and never allocates
//!   a second same-line entry: it is retained in its held
//!   input / service record and rechecked until the entry
//!   settles, then merges or hits. The waiter list grows only
//!   below `MAX_W`; a full list retains the confirmed input
//!   (backpressure, no drop, no second entry), and an exact
//!   replay of a request that already owns a waiter adds no
//!   second waiter. Entry allocation is reserve-admitted
//!   (`pure::alloc_admitted`): demand cannot consume
//!   `WriteReserve`, writes cannot consume `DemandReserve`,
//!   hints use only the shared remainder; merging into a live
//!   entry needs no allocation and is never reserve-gated. A
//!   confirmed demand (load, drain, ordered store, IC/MMU, A/D)
//!   promotes a hint acquisition before the next fill
//!   arbitration, which then issues it at demand rank.
//! - Exclusive verdict (§6.3): `excl` is set only for an authorized NC
//!   LR/SC and is forwarded on the memory port in exclusive form; the
//!   system reservation monitor's verdict returns in `PL2MemResp.exok`,
//!   is captured in the NC slot, and is relayed unchanged. No path
//!   derives `exok` from the request flag: a cacheable access performs
//!   no monitor operation, so its `exok` is clear, and an NC exclusive
//!   whose endpoint grants nothing reports unsupported/lost, distinct
//!   from a fault.
//! - I5 service (PL2 side, spec §§1.3-1.4, 3.6-3.7, ADR-0007): ICache
//!   miss, MMU PTE read, PTE A/D CAS (depth-2 queue, one engine) and
//!   I/D prefetch queues share the MSHR/fill path with demand; a hint
//!   allocates only outside the demand/write reserve and never takes a
//!   demand waiter's place. A/D compare+write is one tick-local atomic
//!   step against every PL2-local copy (array, WB, fill, drain waiter,
//!   push, staged response); CHI flit/link handling is the RN-F
//!   adapter seam above the internal snoop intake below.
//! - I6 uncached order (spec §6, ADR-0008): NC slots carry accept
//!   sequence, byte span, endpoint record (8) and CHI order/device
//!   defaults; acceptance classifies the span against the platform
//!   endpoint map (`state_endpoint_map`, configured only while no
//!   NC slot/record/intake is live, refused counted otherwise):
//!   a mapped span takes the range order domain (plus ordering
//!   source), home node, width cap and forced-order flag, an
//!   unmapped span keeps the exact fallback seam (normal NC by
//!   4 KiB page, device/IO one conservative domain per class),
//!   and an unsupported target/shape (snoopable range, span
//!   crossing a range limit, device/exclusive wider than the
//!   endpoint, exclusive unsupported) faults in the slot before
//!   any issue, exactly once. Independent normal-NC endpoints
//!   overlap, device/IO streams serialize per endpoint,
//!   byte-overlap and strong-IO predecessors gate issue, and
//!   `order_req` cuts complete only after
//!   predecessor NC/cacheable obligations drain. Each ordered
//!   access carries hart (`tid`), order position and class on
//!   the L1D port (spec 1.2); the scheduler selects the oldest
//!   ready slot per hart with fair rotation across harts, and
//!   order cuts compare (tid, order), with accept sequence only
//!   as the cross-hart tiebreak / unordered fallback. The live
//!   order-cut table holds `NUM_ORDER` cuts (default 16, so
//!   more than four harts hold concurrent cuts); acceptance is
//!   backpressured while it is full, and a duplicate live
//!   `(tid, id)` cut is held in the intake register until the
//!   original completes -- never a second live entry and never
//!   a silent drop.
//! - A5 freshness (semi-auto ruling, spec/correctness stands, H22/H23):
//!   refill pushes recompute the freshest line at send and load
//!   responses recompute at response (resident/WB/fill/drain-waiter/
//!   held-store overlay in serialization order); cover-removing events
//!   (WB completion, install, drain merge, A/D write) patch staged
//!   consumers so no stale copy can install or respond.
//! - A6 CLEAN check: CLEAN preserves the resident copy and does not
//!   suppress a refill push (spec §3.8 suppresses only obsolete
//!   pushes; INVAL/FLUSH suppress). The push content is fresh-at-send
//!   and the ack still waits for writeback completion.
//! - I3/I4 hooks (ADR-0006/0007, pl2_chi): inclusive I/D presence
//!   bits (spec 2.4; D set before a refill push can be accepted,
//!   I set before an ICache fill/prefetch response can be
//!   accepted, cleared only on back-invalidation acknowledgment
//!   or proof of absence) feed presence-aware victim ranking
//!   (3.3), and the way-predictor array (3.2) trains on verified
//!   demand hits.
//! - Snoop/back-invalidation integration (spec 1.2, 2.4, 5.3,
//!   5.4): eight snoop slots drive `snoop_inv_req` to L1DCache
//!   and `ic_inv_req` to ICache, block new copies of the key,
//!   revoke older fills/pushes/service captures and
//!   provisional speculative matches, and emit
//!   exactly one `release_event` per external invalidation,
//!   waiting for its acknowledgment before the external
//!   response. The same slots withdraw L1 copies ahead of a
//!   replacement victim and ahead of FLUSH/INVAL maintenance.
//!   The external snoop intake/response is the internal seam
//!   the CHI RN-F adapter drives; decisions reuse
//!   `pl2_chi::snoop_decision`. CHI flit/link integration is
//!   the RN-F adapter in `pl2_flit` (RXSNP/TXREQ/TXRSP/TXDAT,
//!   DVM flits, PreferUnique grant, link deactivation drain,
//!   NC endpoint map), composed through `SnoopPortCL`.
//! - Shared-state permission (spec 5.1/5.3, 3.4): one shared bit
//!   per line beside valid/dirty gives the stable I/SC/UC/SD/UD
//!   state. A snoop final state is retained (a downgrade to
//!   Shared is not forgotten), the adapter reports a returned
//!   fill/grant state on `perm_update_req`, and a local write
//!   (drain/scalar/CBO.ZERO merge, PTE A/D CAS) to a Shared
//!   resident holds behind an identity-tagged
//!   `perm_upgrade_req` (CleanUnique seam) until the matching
//!   `perm_upgrade_grant` returns Unique; a Shared/Invalid
//!   grant or a conflicting snoop makes the held write
//!   re-request or reacquire, never modify a lost copy. A
//!   snoop orders before an unpermissioned held write/CAS
//!   (its bytes are excluded from the snoop data), so no
//!   snoop waits for a grant that may depend on its response
//!   (5.4). A returned-state report for an absent line joins
//!   in a bounded buffer and applies at the fill install (or
//!   folds into a live MSHR fill state); it is never dropped,
//!   and a full buffer backpressures the report intake. The
//!   demand-wire fill carries its own returned state, which
//!   supersedes an older joined report for the same line; the
//!   generic (ownerless) completion path relies on the join.
//! - Demand wire routing (spec 5.1/5.2/6.1-6.3): composed
//!   (`construct_demand_wire`), demand/service/prefetch fill
//!   (ReadClean; ReadUnique for a partial store-merge
//!   acquisition, MakeUnique when the held payload covers
//!   the full line), victim/maintenance copyback
//!   (WriteBackFull, or WriteCleanFull for a retained
//!   CLEAN), maintenance CMOs (CleanShared/CleanInvalid,
//!   MakeInvalid only under explicit destructive
//!   permission; a dirty resident copybacks first and the
//!   CMO follows from the same record, a clean/absent line
//!   issues the CMO directly, and the ack waits for the
//!   final completion), Evict for a clean victim drop
//!   when a record slot is free (silent removal otherwise,
//!   never an install deferral), and exact-size NC
//!   (ReadNoSnp/WriteNoSnp to the mapped endpoint home
//!   node where the platform map supplies one, the default
//!   home otherwise; normal-NC spans partitioned into
//!   aligned power-of-two transfers no wider than the
//!   endpoint cap, device/exclusive spans one exact
//!   transfer or a pre-issue fault) issue on
//!   `chi_txn_req` with the mem-id as owner identity; the
//!   exactly-one `chi_txn_done` completion installs the fill
//!   with the returned Resp permission, releases the
//!   writeback (restoring dirty on a failed retained clean)
//!   or assembles the NC span, matched by owner, operation
//!   and address so a duplicate/stale completion changes no
//!   state. The legacy `pl2_mem_req`/`pl2_mem_resp` port is
//!   the standalone/TB form only: it carries no Resp state,
//!   so a legacy load fill installs UniqueClean and a store
//!   fill UniqueDirty. Composed, the CleanUnique grant is
//!   likewise the TXREQ completion through `SnoopPortCL`,
//!   echoing the request identity (see `PermUpgradeReq`);
//!   a standalone PL2 keeps the auto-grant sink binding,
//!   which echoes the identity and defines no semantics.
//! - DVM wiring (spec 5.3): `ext_dvm_req` parts join in four
//!   slots with no data tag lookup; dispatch to the selected
//!   participant (TLBI barrier by tid, ICache flush, BTB flush)
//!   starts only after both parts arrive, and `ext_dvm_resp`
//   waits for the participant completion (BTB flush has no
//!   ack port, so acceptance completes it; Sync needs only
//!   both parts). Unmatched participant completions are
//!   ignored: the TLBI/ICache completion ports are shared
//!   with locally initiated operations. In the composed CPU
//!   the participants are real: `DvmParticipantCL` merges
//!   each DVM source with its local source and routes
//!   completions by origin, so the shared-port ambiguity
//!   does not arise there. DVM flits route through the wire
//!   adapter under its in-profile payload packing and
//!   complete as SnpResp Resp=I (no SnpDVMOpResp opcode
//!   exists in CHI); malformed parts refuse counted, never
//!   silently.
//! - Speculative demand (spec 1.1/3.1/3.2/4.1/4.2): a C1 offer
//!   captures into a per-lane slot (two deep, so a fresh group per
//!   cycle never waits on the C3 resolution of an older offer on
//!   the lane) and reserves confirmed-service capacity. Before
//!   keep only tag comparison, predictor read and temporary
//!   control occur: no data read, replacement change, predictor
//!   training, reservation, victim clean or memory request. The
//!   first tag grant is arbitrated at C2 at rank 4 (below
//!   confirmed demand/drain/maintenance, above prefetch); a lost
//!   grant retries once, retry before new speculative lookups,
//!   for a C3 read. Keep converts the capture to the demand in
//!   the ordinary intake datapath (hit token, MSHR waiter, push,
//!   presence, training) anchored at the offer edge when the
//!   lookup result is live; cancel discards it with no result,
//!   no training and no presence change. A maintenance
//!   invalidation or a live snoop/back-invalidation slot for
//!   the line revokes the provisional match; keep then enters
//!   confirmed service and rechecks behind the snoop order
//!   point, so no stale copy installs or resurrects.
//! - Warm shutdown (spec 6.4): `warm_shutdown_req` stops new
//!   load/service/prefetch/speculative/control/order offers
//!   at their ready gates (held upstream, exactly once on
//!   resume; speculative capture refuses with no obligation),
//!   drains PL2-accepted work, then scans one set per cycle
//!   in repeated passes: a dirty line is cleaned retained
//!   (`WriteCleanFull`, dirty restored and the clean retried
//!   on error, never a false completion), L1 copies are
//!   withdrawn through the internal back-invalidation slots,
//!   and the clean copy is invalidated (silent removal, as
//!   for a clean victim). The store channel stays open as
//!   the drain path during drain/scan (Sbuffer prerequisite
//!   drains merge and are cleaned in a later pass; a pass
//!   with store/install/merge/permission activity repeats),
//!   and external snoop/DVM service continues until the
//!   link deactivates. `warm_shutdown_done` emits exactly
//!   once after an empty, inactive, quiescent pass; offers
//!   stay stopped in DONE until `warm_shutdown_resume`
//!   (link re-activation). The composed `SnoopPortCL`
//!   requests shutdown on a deactivate command while the
//!   link stays Active and deactivates the wire only on
//!   done, so copyback and snoop service keep the link.
//! - Reserved-way generations (spec 2.3/3.3/3.4): an
//!   allocating acquisition acquires a reserved way
//!   (bank, row, way, owner transaction entry, 8-bit
//!   generation) in the issue grant, before the read
//!   leaves PL2; a full-overwrite acquisition with no
//!   external read acquires at its install grant. Victim
//!   choice excludes reserved ways (invalid unreserved
//!   first, then clean without L1 copies, tree tie-break);
//!   a demand with no eligible way revokes an unpromoted
//!   prefetch reservation, otherwise the fill waits. The
//!   reservation snapshots the victim key, permission,
//!   presence and dirty generation (a per-way counter
//!   bumped by every dirtying merge/install). Install
//!   rechecks owner, generation, victim key, permission,
//!   dirty state/generation and L1 acknowledgments under
//!   the same exclusive grant as the destructive write:
//!   a stale generation or a victim dirtied again rejects
//!   the install, refreshes/reacquires the reservation
//!   with a new generation and retries next cycle; a
//!   victim cleaned or invalidated meanwhile installs
//!   over the now-safe way. The old key loses visibility
//!   and the new key becomes valid in the single install
//!   commit, which carries only the complete returned
//!   line, so no partial sector set is ever visible. A
//!   generation candidate that would alias a live
//!   reference (a stale MSHR reference or a victim
//!   copyback record for the same way) is not issued:
//!   acquisition waits for that reference to drain
//!   (wrap drain) or takes another eligible way. A
//!   victim/copyback record owns its snapshot and dirty
//!   generation before issue, with location, permission,
//!   release phase and copyback identity; a retained
//!   clean clears dirty only for its matching snapshot
//!   generation, so bytes dirtied after the snapshot
//!   keep their obligation and need another clean or
//!   copyback before removal.
//! - FO4 stage split (spec 4.1/4.2, High tier 8-10, usable
//!   5-8): a hit registers tag/way at accept, captures and
//!   resolves transient/store overlay at accept+1, selects
//!   bytes at accept+2 and routes from the age-ordered return
//!   queue at `ready_cycle`; return arbitration is insertion
//!   into per-channel queues ordered by `(ready_cycle, seq)`
//!   at token creation (rotating-cursor allocation, F12),
//!   and emission arbitrates token/NC/MSHR-waiter returns
//!   by ready age with rotating source priority (4.2),
//!   instead of rescanning every token and recomputing the
//!   freshest line. Hit latency and return width are
//!   AgeLimit are unchanged; a refresh push leaves at the
//!   data stage (accept+1), still ahead of the result. A
//!   same-cycle maintenance clear of the hit way captures
//!   data at accept (rare bypass); install/ctrl-maintenance
//!   against a pending tag stage defers one cycle (rare).
//! - Cluster/bank schedule (spec 2.1/2.2/4.1/4.2/5.3/7): a
//!   per-cycle grant ledger arbitrates every array access by
//!   target cluster/bank/tag subbank. Each tag subbank grants
//!   at most one operation (same-line requests coalesce into
//!   that one operation, so a same-line fast cohort keeps its
//!   accept+L2_LAT edge); bank data RAMs conflict by way and
//!   sector; a write needs the write-capable service port of
//!   its own cluster (2 service ports/cluster, 1 write-capable)
//!   and a request uses only its target cluster. Rank order is
//!   snoop (1) > aged compulsory (2, AgeLimit losses) >
//!   confirmed demand/drain/maintenance/instruction/MMU/fill
//!   (3) > speculative retry then lookup (4) > prefetch and
//!   predictor update (5), rotating among equal-rank sources.
//!   The snoop scheduler checks the shared tag subbank,
//!   transaction entries, victim records and local writes in
//!   parallel before its decision grant. Return selection is
//!   two-level: each cluster selects up to R local load
//!   results, the shared output admits up to R across the two
//!   clusters and the uncached engine by ready age with
//!   rotating source priority. Uncontested timing is
//!   unchanged; only a genuine subbank/way-sector/port
//!   conflict defers the losing operation, and a hit data
//!   stage deferral is absorbed by the L2_LAT slack before
//!   the ready edge moves. Ledger arrays are sized from
//!   the C/K/U/ASSOC geometry parameters (smaller and
//!   larger than spec alike), every service class gates
//!   on its cluster service port (drain, maintenance and
//!   confirmed retry included, with rank-2 reservations
//!   for aged work), a hint waiting on its own acquisition
//!   holds no service port, and fresh-at-send/response
//!   captures, refill-push send, snoop capture and the
//!   warm-shutdown scan claim their tag/data RAMs and
//!   defer exactly once on a loss. The way predictor RAM
//!   is selected by the spec cluster/bank/subbank slices;
//!   only the remaining line bits fold into its row.
//! - Memory-port arbitration (§3.10): WB priority when `wb_occ >= NUM_WB / 2`,
//!   else 3-way RR over WB / FILL / NCIO; I5 (1 outstanding req per line) and
//!   I6 (WB-before-FILL per line).

use crate::cl::params::{CACHE_BLK_SIZE, DCACHE_READ_PORTS, L1_HIT_LAT, L2_HIT_LAT};
use crate::cl::pl2_chi::{ChiReqOp, CohState, SnoopOp, SnoopRespKind};
use crate::cl::pl2_flit::{
    EndpointMap, EndpointRange, RespErr, WireCritBeat, WireTxnDone, WireTxnReq, MEM_ATTR_DEVICE,
    PA_BITS,
};
use crate::cl::types::{
    BTBFlushReq, CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, DcacheBankByte, ICacheFlushAck,
    ICacheFlushReq, ICacheMemReq, ICacheMemResp, IcInvAck, IcInvReq, L1DPL2LoadReq, L1DPL2LoadResp,
    L1DPL2StoreReq, L1DPL2StoreResp, MMUADResp, MMUADWrite, MMUPL2Req, MMUPL2Resp, PL2MemReq,
    PL2MemResp, PL2RefillPush, Pl2LookupOffer, Pl2Resolve, Pl2ReturnHint, ReleaseAck, ReleaseEvent,
    SnoopInvAck, SnoopInvReq, UndrainedProbeResp, CACHE_LINE_ZERO, CBO_CLEAN, CBO_FLUSH, CBO_INVAL,
    CBO_INVAL_DESTRUCTIVE, CBO_NONE, CBO_ZERO, DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO, FLUSH_INVALIDATE_ALL,
    FLUSH_INVALIDATE_BY_VA, MEM_ACCESS_DATA, MEM_ACCESS_FETCH, MEM_ACCESS_STORE, MEM_ACCESS_WALKER,
    MEM_TYPE_CACHEABLE, MEM_TYPE_NC, RELEASE_ID_NONE,
};
use ratchet::{
    cl_component, cl_impl, probe, Bits, Caller, ClTrace, Pending, PendingBatch, ProbeState,
};

/// Sector geometry (spec 2.1/7.1): line `B = 64`, sector
/// `S = 16`, four sectors per line. Each bank holds one data
/// RAM per way and sector; the data row is the set within the
/// bank. A mapped access enables each selected sector once; a
/// full-line access selects every sector of one way.
pub const PL2_SECTOR_BYTES: usize = 16;
pub const PL2_NUM_SECTORS: usize = 4;
pub const PL2_SECTOR_MASK_ALL: u64 = 0b1111;
pub type Pl2SectorBytes = [u8; PL2_SECTOR_BYTES];
pub const PL2_SECTOR_ZERO: Pl2SectorBytes = [0u8; PL2_SECTOR_BYTES];

pub const ST_ALLOCATED: u8 = 0;
pub const ST_MEM_ISSUED: u8 = 1;
pub const ST_FILL_DONE: u8 = 2;
pub const ST_PUSH_PENDING: u8 = 3;

/// Transaction local phases (spec 3.10), stored per entry
/// in `MSHREntry::phase` and read by the scheduler (issue,
/// install, retirement, hazard and service-wait decisions).
/// FREE: invalid entry. SELECT: allocated, merging waiters
/// and securing resources (also the protected re-SELECT of
/// a replayed entry securing its way again). READY: section
/// 3.3 permits issue -- unique key, no writeback blocker,
/// a reservable way -- but the send has not been granted;
/// a lost precondition returns it to SELECT. ACTIVE: sent,
/// recording beats/permissions/retry. SETTLE: fill landed
/// (or no-fetch overwrite allocated), install/bypass/fault
/// decision pending. REPLAY: settle lost its reservation
/// with work unresolved; waiter identities are preserved,
/// the old CHI identity is cleared, and the entry re-enters
/// SELECT with protected priority. RETIRE: settled,
/// discharging waiter/push obligations before FREE.
/// Transitions may complete within one cycle when the
/// grants align (an uncontested allocation runs
/// FREE->SELECT->READY->ACTIVE in its issue cycle, a
/// settled entry with no remaining obligation runs
/// SETTLE->RETIRE->FREE), so storing the phase adds no
/// common-case deferral; a phase is stored across cycles
/// exactly when its exit grant is withheld.
pub const TXN_PHASE_FREE: u8 = 0;
pub const TXN_PHASE_SELECT: u8 = 1;
pub const TXN_PHASE_READY: u8 = 2;
pub const TXN_PHASE_ACTIVE: u8 = 3;
pub const TXN_PHASE_SETTLE: u8 = 4;
pub const TXN_PHASE_REPLAY: u8 = 5;
pub const TXN_PHASE_RETIRE: u8 = 6;

pub const CLS_LOAD: u8 = 0;
pub const CLS_STORE: u8 = 1;

/// Transaction-entry allocation classes for reserve admission
/// (spec 2.3/7.2, `pure::alloc_admitted`).
pub const ALLOC_DEMAND: u8 = 0;
pub const ALLOC_WRITE: u8 = 1;
pub const ALLOC_PREFETCH: u8 = 2;

/// Spec bank count (spec 7.1: clusters x banks per
/// cluster = 2 x 4). A reserved way names its bank as
/// `cluster * NUM_BANKS + bank` and its row as the set
/// within the bank, slicing the flat index with the
/// sector mapping (`pure::cluster_of`/`bank_of`/
/// `set_in_bank_of`); the geometry's bank count is
/// `NUM_CLUSTERS * NUM_BANKS`, of which this is the
/// spec-geometry value.
pub const PL2_BANKS: usize = 8;

/// Victim release phases (spec 2.3 victim record): the
/// snapshot is captured, L1 copies are withdrawing, the
/// copyback has issued, or the way is released.
pub const VICTIM_RELEASE_NONE: u8 = 0;
pub const VICTIM_RELEASE_CAPTURED: u8 = 1;
pub const VICTIM_RELEASE_WITHDRAWING: u8 = 2;
pub const VICTIM_RELEASE_COPYBACK: u8 = 3;
pub const VICTIM_RELEASE_DONE: u8 = 4;

/// Reserved way (spec 2.3): bank, row, way, owner
/// transaction entry and generation. One record per
/// physical way (`state_resv`, whose generation field
/// retains the last issued generation after release so
/// the next acquire advances it) and one reference per
/// MSHR. A reference is live while its MSHR holds it,
/// including after revocation, until it reacquires or
/// retires; acquisition never reuses a generation value
/// a live reference to the same way still names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct ReservedWay {
    pub valid: bool,
    pub bank: usize,
    pub row: usize,
    pub way: usize,
    pub owner: usize,
    pub generation: u8,
}

pub const RESERVED_WAY_EMPTY: ReservedWay = ReservedWay {
    valid: false,
    bank: 0,
    row: 0,
    way: 0,
    owner: 0,
    generation: 0,
};

/// Victim snapshot taken when a way is reserved
/// (spec 2.3/3.3): old key, dirty generation, location,
/// permission, L1 presence and release phase. Install
/// rechecks every field against the resident way; a
/// mismatch that makes the way unsafe rejects the
/// install and refreshes this snapshot under a new
/// reservation generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct VictimSnapshot {
    pub valid: bool,
    pub line_addr: u64,
    pub dirty: bool,
    pub dirty_generation: u8,
    pub index: usize,
    pub way: usize,
    pub permission: CohState,
    pub pres_i: bool,
    pub pres_d: bool,
    pub release_phase: u8,
}

pub const VICTIM_SNAPSHOT_EMPTY: VictimSnapshot = VictimSnapshot {
    valid: false,
    line_addr: 0,
    dirty: false,
    dirty_generation: 0,
    index: 0,
    way: 0,
    permission: CohState::Invalid,
    pres_i: false,
    pres_d: false,
    release_phase: VICTIM_RELEASE_NONE,
};

// Spec §6.1 three-bit memory types (LSQ encoding; 3/4/6 are invalid
// and fault before issue).
pub const MT_NORMAL_NC: u8 = 0b001;
pub const MT_MEMORY_IO: u8 = 0b010;
pub const MT_DEVICE_NC: u8 = 0b101;
pub const MT_DEVICE_IO: u8 = 0b111;
// CHI-E.b defaults for the uncached bridge seam (spec §6.1-6.2, Q3):
// SnpAttr=0, Cacheable=0, Allocate=0, EWA=0 on every NC transfer;
// Device=1 except normal NC; Endpoint Order for ordered streams,
// no order for independent normal NC.
pub const CHI_ORDER_NONE: u8 = 0b00;
pub const CHI_ORDER_ENDPOINT: u8 = 0b11;

// Service kinds (§§1.3-1.4) and prefetch destination/event codes (§3.7).
pub const SVC_IC: u8 = 1;
pub const SVC_MMU_RD: u8 = 2;
pub const SVC_IPF: u8 = 3;
pub const SVC_DPF: u8 = 4;
pub const PF_DEST_PL2: u8 = 0;
pub const PF_DEST_ICACHE: u8 = 1;
pub const PF_DEST_L1D: u8 = 2;
pub const PF_ATTR_CACHEABLE: u8 = 1;
pub const PF_EV_USEFUL: u8 = 0;
pub const PF_EV_LATE: u8 = 1;
pub const PF_EV_UNUSED: u8 = 2;
pub const PF_EV_REJECTED: u8 = 3;
pub const PF_EV_DROPPED: u8 = 4;
pub const PF_EV_DELIVERED: u8 = 5;

// Order-cut predecessor/successor classes (§6.3).
pub const ORDER_CLASS_CACHEABLE: u8 = 1;
pub const ORDER_CLASS_NC: u8 = 2;
pub const ORDER_CLASS_IO: u8 = 4;

// Platform async-fault kinds (§3.9; encoding matches the LSQ
// ASYNC_FAULT_* values so the adapter needs no translation).
pub const PL2_ASYNC_STORE_WRITEBACK: u8 = 0;
pub const PL2_ASYNC_STORE_MERGE_FILL: u8 = 1;

/// Prefetch request (§1.4 plus the ICache flush epoch of §1.3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PrefetchReq {
    pub space: u8,
    pub line_addr: u64,
    pub destination: u8,
    pub attributes: u8,
    pub source_id: usize,
    pub epoch: u64,
}

/// Prefetch feedback (§1.4/§3.7): `(source_id, event)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PrefetchFeedback {
    pub source_id: usize,
    pub event: u8,
}

/// Epoch-qualified ICache prefetch delivery (§1.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct IcPrefetchPush {
    pub space: u8,
    pub line_addr: u64,
    pub line_data: CacheLineBytes,
    pub epoch: u64,
}
pub const IC_PREFETCH_PUSH_EMPTY: IcPrefetchPush = IcPrefetchPush {
    space: 0,
    line_addr: 0,
    line_data: CACHE_LINE_ZERO,
    epoch: 0,
};

/// Order cut (§§1.2, 6.3): predecessors in `pred` classes at or
/// before `cut` in hart order must reach their observation
/// point; `succ` NC/IO classes after the cut do not issue
/// before `order_done`. Cacheable drain obligations (combined
/// bytes, no single hart position) still complete against the
/// accept-sequence write watermark.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct OrderReq {
    pub tid: usize,
    pub cut: u64,
    pub pred: u8,
    pub succ: u8,
    pub id: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct OrderDone {
    pub tid: usize,
    pub id: usize,
}

/// Platform error event (§3.9): aligned line, all-ones hart sentinel,
/// machine privilege (3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct AsyncFault {
    pub space: u8,
    pub kind: u8,
    pub line_addr: u64,
    pub hart: usize,
    pub priv_mode: u8,
}

/// External snoop intake (spec 5.3): the internal seam the CHI
/// RN-F adapter drives after RXSNP decode. `snoop_id` is the
/// adapter identity carried through back-invalidation, the
/// release event and the response; it must differ from
/// `RELEASE_ID_NONE` and from every live snoop identity.
/// `prefer_unique_grant` is the adapter's SnpPreferUnique
/// permission: true means the Unique (invalidate) action is
/// permitted/preferred by the requester, false forces the
/// Shared (downgrade) action and is always legal. PL2 makes
/// the final choice at the snoop decision point: even with
/// grant=true it takes the Shared action when an L1D/ICache
/// copy is present or a held write/permission upgrade is
/// live for the line, protecting active local use (incl. an
/// exclusive sequence whose line is L1-resident; reservation
/// state itself lives in the LSQ and is not consulted).
/// `do_not_go_to_sd` is the CHI DoNotGoToSD field: a
/// Shared-action outcome must not retain SharedDirty (the
/// dirty obligation transfers with the data and the retained
/// state is SharedClean).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct ExtSnoopReq {
    pub space: u8,
    pub line_addr: u64,
    pub snoop_id: u16,
    pub op: SnoopOp,
    pub ret_to_src: bool,
    pub prefer_unique_grant: bool,
    pub do_not_go_to_sd: bool,
}

pub const EXT_SNOOP_REQ_EMPTY: ExtSnoopReq = ExtSnoopReq {
    space: 0,
    line_addr: 0,
    snoop_id: 0,
    op: SnoopOp::Query,
    ret_to_src: false,
    prefer_unique_grant: false,
    do_not_go_to_sd: false,
};

/// External snoop completion (spec 5.3/5.4): emitted only after
/// back-invalidation acknowledgments and, when owed, LSQ
/// acceptance of the release event. `line_data` is the freshest
/// line at the snoop order point when `data_valid`; the adapter
/// encodes the CHI response and owns dirty responsibility when
/// `dirty_transfer` is set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct ExtSnoopResp {
    pub snoop_id: u16,
    pub data_valid: bool,
    pub line_data: CacheLineBytes,
    pub departed_d: bool,
    pub final_invalid: bool,
    pub dirty_transfer: bool,
    /// Resident state at the snoop order point and the final
    /// state retained after it (spec 5.1/5.3): the adapter
    /// encodes Resp from these, never from the opcode alone.
    pub resident_state: CohState,
    pub final_state: CohState,
}

pub const EXT_SNOOP_RESP_EMPTY: ExtSnoopResp = ExtSnoopResp {
    snoop_id: 0,
    data_valid: false,
    line_data: CACHE_LINE_ZERO,
    departed_d: false,
    final_invalid: false,
    dirty_transfer: false,
    resident_state: CohState::Invalid,
    final_state: CohState::Invalid,
};

/// CleanUnique seam (spec 5.1/5.4): a local write (drain,
/// scalar/CBO.ZERO store, PTE A/D CAS) to a Shared resident
/// requests Unique permission on `perm_upgrade_req`; the
/// write holds in protected storage, unmerged and without a
/// response, until the matching grant returns Unique.
///
/// Contract for the CHI adapter (the TXREQ wire layer):
/// - PL2 allocates `upgrade_id` (nonzero, unique among live
///   requests, fresh on every re-request) and presents at
///   most four live requests; a fifth held write waits in
///   PL2 with no request presented (backpressure, no drop).
///   Requests for one line coalesce: a held store and a held
///   CAS for the same line share one request and release in
///   store-then-CAS order on one Unique grant.
/// - The adapter issues one CleanUnique per accepted request
///   (rechecking its own transaction state at issue, 5.1;
///   `resident_state` is the Shared state at presentation,
///   SC or SD, and a retained data source exists) and
///   returns exactly one `PermUpgradeGrant` per request on
///   `perm_upgrade_grant`, echoing `line_addr` and
///   `upgrade_id`. RetryAck/PCrd handling stays inside the
///   adapter: a retry is not a second request or grant.
/// - `granted_state` is the final permission from the
///   completion Resp and dirty-transfer indication, never
///   the request opcode (5.1): UC/UD grants Unique, SC/SD
///   is a refused/downgraded upgrade, Invalid reports the
///   copy lost to a conflicting invalidation. The adapter
///   folds PassDirty into the dirty bit of `granted_state`.
/// - A grant may arrive while a snoop for the line is live
///   or after the line was invalidated, downgraded or
///   replaced: PL2 rechecks the resident copy at grant and
///   never modifies or resurrects a lost copy. A grant whose
///   identity matches no live request (duplicate, stale, or
///   unsolicited) is ignored and changes no state.
/// - On a Shared grant PL2 retains the granted Shared state
///   (dirty obligation is never dropped by a grant: the
///   retained dirty bit is resident-dirty OR granted-dirty)
///   and re-requests with a fresh identity. On Invalid with
///   the copy already gone the held write reacquires as a
///   miss; on Invalid with the copy still resident PL2
///   retains it and re-requests rather than discarding
///   dirty bytes, so the adapter presents Invalid only as
///   the completion after a conflicting invalidation.
/// - PL2 presents no request while a snoop for the line is
///   live, and a snoop orders before an unpermissioned held
///   write, so the adapter never has to serialize a
///   CleanUnique issue against its own snoop response for
///   the same line at this seam; CHI hazard rules for the
///   issued transaction remain the adapter's (5.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PermUpgradeReq {
    pub space: u8,
    pub line_addr: u64,
    pub resident_state: CohState,
    pub upgrade_id: u16,
    /// Full-overwrite form (spec 5.1): the held write
    /// supplies every byte, so the adapter issues
    /// MakeUnique (unique without data) instead of
    /// CleanUnique. The grant contract is unchanged: the
    /// returned state, never the opcode, grants Unique.
    pub make_unique: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PermUpgradeGrant {
    pub space: u8,
    pub line_addr: u64,
    pub granted_state: CohState,
    pub upgrade_id: u16,
}

/// Adapter report of a returned fill/grant state (spec 5.1:
/// final permission comes from the returned state and dirty
/// transfer indication). A resident line takes the reported
/// state at once. An absent line joins: the report folds
/// into a live MSHR fill state for the line, or waits in
/// the bounded join buffer (`PL2_PERM_JOIN_SLOTS`) and
/// applies when the line installs; a newer report for the
/// same line coalesces over a joined one. A full join
/// buffer backpressures `perm_update_req` (the producer
/// holds the report), so no report is silently dropped.
/// An Invalid report confirms no copy is held: it retires
/// a joined report for the line and creates no copy. A
/// snoop final state, a matched upgrade grant, a retained
/// clean completion and FLUSH/INVAL maintenance supersede
/// a joined report, so a stale state cannot resurrect on a
/// later fill; CLEAN discharges only its dirty bit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PermUpdate {
    pub space: u8,
    pub line_addr: u64,
    pub state: CohState,
}

pub const PERM_UPGRADE_REQ_EMPTY: PermUpgradeReq = PermUpgradeReq {
    space: 0,
    line_addr: 0,
    resident_state: CohState::Invalid,
    upgrade_id: 0,
    make_unique: false,
};
pub const PERM_UPGRADE_GRANT_EMPTY: PermUpgradeGrant = PermUpgradeGrant {
    space: 0,
    line_addr: 0,
    granted_state: CohState::Invalid,
    upgrade_id: 0,
};
pub const PERM_UPDATE_EMPTY: PermUpdate = PermUpdate {
    space: 0,
    line_addr: 0,
    state: CohState::Invalid,
};

/// DVM operations (spec 5.3; mirrors `pl2_chi::DvmOp`).
pub const DVM_OP_TLBI: u8 = 0;
pub const DVM_OP_BP_INV: u8 = 1;
pub const DVM_OP_IC_INV_PHYS: u8 = 2;
pub const DVM_OP_IC_INV_VIRT: u8 = 3;
pub const DVM_OP_SYNC: u8 = 4;
pub const PL2_DVM_SLOTS: usize = 4;

/// One part of a DVM snoop (spec 5.3): both parts (`part` 0
/// and 1, same `dvm_id`/`op`/`tid`) must arrive before the
/// selected participant starts. No data tag lookup occurs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct ExtDvmReq {
    pub dvm_id: u16,
    pub op: u8,
    pub part: u8,
    pub tid: usize,
    pub addr: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct ExtDvmResp {
    pub dvm_id: u16,
    pub op: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct DvmSlot {
    pub valid: bool,
    pub dvm_id: u16,
    pub op: u8,
    pub tid: usize,
    pub addr: u64,
    pub part0: bool,
    pub part1: bool,
    pub sent: bool,
    pub acked: bool,
}

pub const DVM_SLOT_EMPTY: DvmSlot = DvmSlot {
    valid: false,
    dvm_id: 0,
    op: DVM_OP_SYNC,
    tid: 0,
    addr: 0,
    part0: false,
    part1: false,
    sent: false,
    acked: false,
};

/// One live CleanUnique upgrade (spec 5.1): allocated when a
/// held write first needs Unique, presented once (`sent`)
/// with its identity, retired exactly once by the matching
/// grant, a conflicting invalidation, or a store-fill
/// install that reacquired the line Unique.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PermUpgSlot {
    pub valid: bool,
    pub line_addr: u64,
    pub sent: bool,
    pub upgrade_id: u16,
    /// A held full-overwrite write coalesced into this
    /// slot before presentation: present MakeUnique.
    pub make_unique: bool,
}

pub const PERM_UPG_SLOT_EMPTY: PermUpgSlot = PermUpgSlot {
    valid: false,
    line_addr: 0,
    sent: false,
    upgrade_id: 0,
    make_unique: false,
};

/// Concurrent CleanUnique upgrades presented to the adapter.
/// Held writes beyond this wait in PL2 (rare-case capacity:
/// one held store plus one CAS head can request at once in
/// this structure, the rest is snoop/grant overlap headroom).
pub const PL2_PERM_UPG_SLOTS: usize = 4;

/// Joined returned-state reports for absent lines (spec
/// 5.1): one entry per line, latest report wins. Beyond
/// this capacity the report intake backpressures; the
/// producer holds the report (rare-case capacity: the
/// generic completion path reports at most one state per
/// wire transaction, and demand fills carry their own).
pub const PL2_PERM_JOIN_SLOTS: usize = 8;

/// Permission-delta slots staged per tick. Sized to the
/// exact producer bound -- one joined-report drain, one
/// upgrade grant, one returned-state report, one retained
/// clean completion and one final state per snoop slot --
/// so no producer can drop a delta on a full cap.
pub const PL2_SHARED_OPS: usize = 4 + PL2_SNOOP_SLOTS;

/// Snoop slots (spec 7.2: eight slots, one issue per cycle).
pub const PL2_SNOOP_SLOTS: usize = 8;

/// Cluster/bank geometry (spec 2.1/7.1 defaults): C clusters,
/// K banks per cluster, U tag subbanks per bank, 16-byte
/// sectors. The flattened set index carries cluster in bit 0,
/// bank in bits 2:1 and the tag-subbank bit in bit 3, so the
/// tag RAM identity is the low four index bits at any
/// geometry with at least C*K*U sets (smaller test geometries
/// fold to fewer RAMs, never to a false parallel grant).
pub const PL2_CLUSTERS: usize = 2;
pub const PL2_BANKS_PER_CLUSTER: usize = 4;
pub const PL2_TAG_SUBBANKS_PER_BANK: usize = 2;
/// Service ports per cluster and the write-capable subset
/// (spec 7.2); a service request uses only its own cluster.
pub const PL2_SERVICE_PORTS_PER_CLUSTER: usize = 2;
pub const PL2_WRITE_PORTS_PER_CLUSTER: usize = 1;
/// Eligible losses before compulsory work enters rank 2
/// (spec 2.2/7.2 AgeLimit).
pub const PL2_AGE_LIMIT: usize = 8;

/// Warm-shutdown sequencer phases (spec 6.4).
pub const WS_IDLE: u8 = 0;
pub const WS_DRAIN: u8 = 1;
pub const WS_SCAN: u8 = 2;
pub const WS_DONE: u8 = 3;

pub const SNOOP_KIND_EXT: u8 = 0;
pub const SNOOP_KIND_VICTIM: u8 = 1;
pub const SNOOP_KIND_MAINT: u8 = 2;

const SNOOP_STAGE_WAIT_ORDER: u8 = 0;
const SNOOP_STAGE_WAIT_ACK: u8 = 1;
const SNOOP_STAGE_WAIT_RELEASE: u8 = 2;
const SNOOP_STAGE_WAIT_RESP: u8 = 3;

/// One live snoop/back-invalidation (spec 5.3): holds the key
/// under local arbitration from acceptance until every response
/// obligation has storage and completes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct SnoopSlot {
    pub valid: bool,
    pub seq: u64,
    pub kind: u8,
    pub stage: u8,
    pub line_addr: u64,
    pub snoop_id: u16,
    pub op: SnoopOp,
    pub ret_to_src: bool,
    pub prefer_unique_grant: bool,
    pub do_not_go_to_sd: bool,
    pub backinv_i: bool,
    pub backinv_d: bool,
    pub sent_i: bool,
    pub sent_d: bool,
    pub ack_i: bool,
    pub ack_d: bool,
    pub departed_d: bool,
    pub release_needed: bool,
    pub release_sent: bool,
    /// The LSQ release event is the L1D departure notice
    /// itself (resident line, L1DCache spec 3.10): PL2 sends
    /// no second `release_event` and waits for the acceptance
    /// acknowledgment routed back through CacheCtrl.
    pub release_via_notice: bool,
    /// LSQ acceptance already returned before the snoop ack
    /// completed the slot (the notice path can overtake a
    /// backpressured snoop acknowledgment).
    pub release_acked: bool,
    pub resident_state: CohState,
    pub final_state: CohState,
    pub final_invalid: bool,
    pub resp_data: bool,
    pub dirty_transfer: bool,
    pub data_valid: bool,
    pub line_data: CacheLineBytes,
}

pub const SNOOP_SLOT_EMPTY: SnoopSlot = SnoopSlot {
    valid: false,
    seq: 0,
    kind: SNOOP_KIND_EXT,
    stage: SNOOP_STAGE_WAIT_ORDER,
    line_addr: 0,
    snoop_id: 0,
    op: SnoopOp::Query,
    ret_to_src: false,
    prefer_unique_grant: false,
    do_not_go_to_sd: false,
    backinv_i: false,
    backinv_d: false,
    sent_i: false,
    sent_d: false,
    ack_i: false,
    ack_d: false,
    departed_d: false,
    release_needed: false,
    release_sent: false,
    release_via_notice: false,
    release_acked: false,
    resident_state: CohState::Invalid,
    final_state: CohState::Invalid,
    final_invalid: false,
    resp_data: false,
    dirty_transfer: false,
    data_valid: false,
    line_data: CACHE_LINE_ZERO,
};

const TOK_LOAD: u8 = 0;
const TOK_STORE: u8 = 1;
const TOK_ACK: u8 = 2;

// Hit-pipeline stage of a load token (spec 4.1 C5-C7 split):
// TAG registers index/way at accept, data capture plus
// transient/store resolve lands the next cycle, byte select
// the cycle after, and the return queue routes at
// ready_cycle. CAPTURED is the rare same-cycle maintenance
// bypass: data is already latched, resolve is still pending.
const TOK_STAGE_DONE: u8 = 0;
const TOK_STAGE_TAG: u8 = 1;
const TOK_STAGE_RESOLVED: u8 = 2;
const TOK_STAGE_CAPTURED: u8 = 3;

const PUSH_ENQ_NONE: u64 = 1u64 << 62;

/// One waiter record (spec 2.3): source (`is_load` plus `tid`;
/// service sources retain their own record and merge by waiting
/// on the entry), request identity (`idx`/`is_frag1`/
/// `cflow_hint`), `order`, selection (`phys_addr`/`size`/
/// `bank_map`, or `drain_mask`/`line_data` for a store waiter),
/// destination (`want_refill` push, `resp_needed` store result)
/// and result credit (`resp_issued`, set only on the accepted
/// response transfer).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PL2Waiter {
    pub tid: usize,
    pub order: u64,
    pub barrier: bool,
    pub idx: usize,
    pub is_frag1: bool,
    pub cflow_hint: usize,
    pub want_refill: bool,
    pub memory_type: u8,
    pub is_load: bool,
    pub phys_addr: u64,
    pub size: u8,
    pub line_data: CacheLineBytes,
    pub drain_mask: u64,
    pub resp_issued: bool,
    pub accept_cycle: u64,
    pub bank_map: [DcacheBankByte; 16],
    pub use_bank_map: bool,
    pub excl: bool,
    /// Ordered store waiter (zero-mask scalar / CBO.ZERO): emit a store
    /// response after install. Drain waiters leave this false.
    pub resp_needed: bool,
}

pub const PL2_WAITER_EMPTY: PL2Waiter = PL2Waiter {
    tid: 0,
    order: 0,
    barrier: false,
    idx: 0,
    is_frag1: false,
    cflow_hint: 0,
    want_refill: false,
    memory_type: MEM_TYPE_CACHEABLE,
    is_load: true,
    phys_addr: 0,
    size: 4,
    line_data: CACHE_LINE_ZERO,
    drain_mask: 0,
    resp_issued: false,
    accept_cycle: 0,
    bank_map: DCACHE_BANK_MAP_EMPTY,
    use_bank_map: false,
    excl: false,
    resp_needed: false,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct MSHREntry<const MAX_W: usize = 8> {
    pub valid: bool,
    /// Fill-data substate (`ST_*`): allocated, issued, fill
    /// landed, push pending. Data-availability checks read
    /// this; local-phase scheduling reads `phase`.
    pub state: u8,
    /// Stored local phase (spec 3.10, `TXN_PHASE_*`).
    pub phase: u8,
    /// Protected-replay priority (spec 3.4/3.10): set when
    /// SETTLE enters REPLAY, retained through the protected
    /// re-SELECT and SETTLE retry, cleared at RETIRE. The
    /// install scheduler picks a protected entry ahead of
    /// an ordinary settling entry, and ordinary allocation
    /// cannot revoke its reservation.
    pub protected: bool,
    pub line_addr: u64,
    pub index: usize,
    pub tag: u64,
    pub access_class: u8,
    pub mem_id: u16,
    pub fill_data: CacheLineBytes,
    /// Returned CHI permission for the fill (spec 5.1: the
    /// Resp state, never the opcode, decides install
    /// permission). `fill_state_valid` is false on the legacy
    /// memory port, which carries no Resp state; install
    /// then keeps the legacy UniqueClean/UniqueDirty form.
    pub fill_state: CohState,
    pub fill_state_valid: bool,
    pub fault: u16,
    pub push_needed: bool,
    pub push_done: bool,
    pub push_enq_cycle: u64,
    pub fill_done_cycle: u64,
    /// Critical-data bypass (spec 3.4): CHI beats received
    /// with a final verdict before the line completes
    /// (bit per 32-byte beat); their bytes are merged into
    /// `fill_data` and a covered load waiter may return
    /// from `crit_cycle + 1` without waiting for the
    /// remaining beat or the install. Installation, push
    /// and retirement still wait for the full fill.
    pub crit_mask: u8,
    pub crit_cycle: u64,
    pub num_waiters: usize,
    pub waiters: [PL2Waiter; MAX_W],
    /// Prefetch provenance (§3.7): 0 demand, 1 IPF, 2 DPF; a demand
    /// coalescing into a hint acquisition sets `pf_promoted`.
    pub pf_kind: u8,
    pub pf_src: usize,
    pub pf_promoted: bool,
    /// Cacheable-write sequence for order cuts (§6.3); 0 = none/old.
    pub wseq: u64,
    /// Reserved-way reference (spec 3.3): acquired in the
    /// issue grant before the allocating read leaves PL2
    /// (at the install grant for a no-fetch overwrite).
    /// `valid` stays set after revocation so the stale
    /// reference remains a live generation reference
    /// until reacquisition or retirement.
    pub resv: ReservedWay,
    /// Victim snapshot captured with the reservation.
    pub victim: VictimSnapshot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct WbEntry {
    pub valid: bool,
    pub line_addr: u64,
    pub line_data: CacheLineBytes,
    pub mem_id: u16,
    pub issued: bool,
    pub wseq: u64,
    /// CLEAN retains the resident copy: on the wire this is
    /// `WriteCleanFull` (retained UC/SC on success, dirty
    /// obligation retained on error, spec 3.9/5.1); a victim
    /// or FLUSH/INVAL removal is `WriteBackFull`.
    pub retain: bool,
    /// Victim record identity (spec 2.3): the dirty
    /// generation of the snapshot this copyback owns
    /// (captured before issue), its location and
    /// permission, the release phase, a copyback identity
    /// allocated at capture (the wire identity is
    /// `mem_id`, assigned at issue), and the reservation
    /// generation whose victim it is, when captured from
    /// a reserved way. A retained clean discharges the
    /// dirty obligation only while the resident dirty
    /// generation still matches `dirty_generation`.
    pub dirty_generation: u8,
    pub loc_index: usize,
    pub loc_way: usize,
    pub permission: CohState,
    pub release_phase: u8,
    pub copyback_id: u64,
    pub resv_generation: u8,
    pub resv_valid: bool,
    /// External transaction this record issues on the
    /// demand wire (spec 5.1): WriteBackFull/WriteCleanFull
    /// copyback, CleanShared/CleanInvalid/MakeInvalid
    /// maintenance, or Evict for a clean victim drop. Only
    /// the copyback forms carry authoritative `line_data`;
    /// the maintenance/Evict forms carry no data phase.
    pub chi_op: ChiReqOp,
    /// Maintenance form owed after a successful local
    /// copyback (spec 3.8: the external maintenance
    /// operation follows local work): 0 = none, else the
    /// `CBO_*` maintenance op whose CHI form
    /// (CleanShared/CleanInvalid) issues from this same
    /// record once the copyback completes, so the gated
    /// ack waits for both exactly-once completions. A
    /// failed copyback suppresses it: the ack faults and
    /// no maintenance completion can certify the line.
    pub cmo_after: u8,
}

pub const WB_ENTRY_EMPTY: WbEntry = WbEntry {
    valid: false,
    line_addr: 0,
    line_data: CACHE_LINE_ZERO,
    mem_id: 0,
    issued: false,
    wseq: 0,
    retain: false,
    dirty_generation: 0,
    loc_index: 0,
    loc_way: 0,
    permission: CohState::Invalid,
    release_phase: VICTIM_RELEASE_NONE,
    copyback_id: 0,
    resv_generation: 0,
    resv_valid: false,
    chi_op: ChiReqOp::WriteBackFull,
    cmo_after: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct NcSlot {
    pub valid: bool,
    pub tid: usize,
    pub order: u64,
    pub barrier: bool,
    pub mem_id: u16,
    pub idx: usize,
    pub is_frag1: bool,
    pub cflow_hint: usize,
    pub is_load: bool,
    pub phys_addr: u64,
    pub size: u8,
    pub data: u64,
    pub memory_type: u8,
    pub issued: bool,
    pub done: bool,
    /// Cycle the response became ready (done first set):
    /// the unified return-age key across token/NC/MSHR
    /// sources (spec 4.2, F12).
    pub ready_cycle: u64,
    pub resp_data: u64,
    pub resp_beat_data: [u8; 16],
    pub bank_map: [DcacheBankByte; 16],
    pub use_bank_map: bool,
    pub excl: bool,
    /// System monitor verdict captured from `PL2MemResp.exok` (§6.3);
    /// clear until the endpoint grants it, and on any fault path.
    pub resp_exok: bool,
    pub resp_error: bool,
    /// Scattered normal-NC bank-map beat: sequence exact 1-byte transfers
    /// lane by lane (`beat_next` = lane in flight / next to issue) instead
    /// of widening to a full-line read.
    pub seq_beat: bool,
    pub beat_next: u8,
    /// I6 order state (§6.2): accept sequence, endpoint record key,
    /// exact byte span [span_lo, span_hi), CHI order/device defaults.
    pub seq: u64,
    pub endpoint: u64,
    pub span_lo: u64,
    pub span_hi: u64,
    pub chi_order: u8,
    pub chi_device: bool,
    /// Platform endpoint binding from acceptance
    /// classification (§6.1): mapped home node for wire
    /// issue and the per-transfer width cap (0 = fallback
    /// seam, uncapped beyond the existing partition form).
    pub home_node: u16,
    pub home_valid: bool,
    pub max_width: u8,
    pub beat_data: [u8; 16],
    /// Wire sub-transfer sequencing (spec 6.1): a normal-NC
    /// exact span partitions into power-of-two CHI transfers
    /// within one line each; `sub_off` bytes of the span have
    /// completed into `resp_buf` (span-relative), and
    /// `cur_addr`/`cur_size` name the transfer in flight.
    /// The legacy port issues the whole span at once and
    /// leaves these at their defaults.
    pub sub_off: u8,
    pub cur_addr: u64,
    pub cur_size: u8,
    pub resp_buf: CacheLineBytes,
}

pub const NC_SLOT_EMPTY: NcSlot = NcSlot {
    valid: false,
    tid: 0,
    order: 0,
    barrier: false,
    mem_id: 0,
    idx: 0,
    is_frag1: false,
    cflow_hint: 0,
    is_load: true,
    phys_addr: 0,
    size: 4,
    data: 0,
    memory_type: MEM_TYPE_CACHEABLE,
    issued: false,
    done: false,
    ready_cycle: 0,
    resp_data: 0,
    resp_beat_data: DCACHE_BEAT_ZERO,
    bank_map: DCACHE_BANK_MAP_EMPTY,
    use_bank_map: false,
    excl: false,
    resp_exok: false,
    resp_error: false,
    seq_beat: false,
    beat_next: 0,
    seq: 0,
    endpoint: 0,
    span_lo: 0,
    span_hi: 0,
    chi_order: CHI_ORDER_NONE,
    chi_device: false,
    home_node: 0,
    home_valid: false,
    max_width: 0,
    beat_data: DCACHE_BEAT_ZERO,
    sub_off: 0,
    cur_addr: 0,
    cur_size: 0,
    resp_buf: CACHE_LINE_ZERO,
};

/// Speculative capture depth per fast lane (spec 1.1/3.1): an
/// offer at C1 resolves at C3 while the next group offers at C2,
/// so two captures per lane are live in steady state. The retry
/// slot is one per fast lane (spec 7.2): each capture retries a
/// lost first grant at most once.
pub const PL2_SPEC_CAP_DEPTH: usize = 2;
/// Confirmed-service capacity reserved by captures (spec 1.1: a
/// capture reserves capacity for a possible confirmed request).
/// Sized to the L1D response pool that bounds outstanding paired
/// demands; capture refuses when captures plus held keeps would
/// exceed it.
pub const PL2_KEEP_DEPTH: usize = 16;

pub const SPEC_GRANT_UNTRIED: u8 = 0;
pub const SPEC_GRANT_GRANTED: u8 = 1;
pub const SPEC_GRANT_FAILED: u8 = 2;
pub const SPEC_GRANT_RETRY_GRANTED: u8 = 3;
pub const SPEC_GRANT_RETRY_FAILED: u8 = 4;

/// One captured speculative lookup (spec 1.1/3.1): identity is
/// lane + generation + acceptance edge; the demand fields are
/// held verbatim for a possible keep. `live_result` is the
/// tag/predictor outcome of a granted read, revoked by a
/// same-line invalidation before resolution.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct SpecCapture {
    pub valid: bool,
    pub generation: u32,
    pub accept_cycle: u64,
    pub tid: usize,
    /// Per-hart order position from the offer (spec 1.1);
    /// the resolve repeats it and a keep demands with it.
    pub order: u64,
    pub phys_addr: u64,
    pub size: u8,
    pub idx: usize,
    pub is_frag1: bool,
    pub cflow_hint: usize,
    pub bank_map: [DcacheBankByte; 16],
    pub use_bank_map: bool,
    pub want_refill: bool,
    pub grant: u8,
    pub live_result: bool,
    pub hit_way_valid: bool,
    pub hit_way: usize,
    pub pred_way_valid: bool,
    pub pred_way: usize,
    pub revoked: bool,
}
pub const SPEC_CAPTURE_EMPTY: SpecCapture = SpecCapture {
    valid: false,
    generation: 0,
    accept_cycle: 0,
    tid: 0,
    order: 0,
    phys_addr: 0,
    size: 0,
    idx: 0,
    is_frag1: false,
    cflow_hint: 0,
    bank_map: DCACHE_BANK_MAP_EMPTY,
    use_bank_map: false,
    want_refill: false,
    grant: SPEC_GRANT_UNTRIED,
    live_result: false,
    hit_way_valid: false,
    hit_way: 0,
    pred_way_valid: false,
    pred_way: 0,
    revoked: false,
};

/// A keep converted to confirmed service (spec 3.1): the demand
/// enters the ordinary load intake with its latency anchored at
/// `base_cycle` (the offer edge for a live predicted result,
/// one cycle later for a live verified result, the keep edge
/// when no live result survives).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct KeepEntry {
    pub valid: bool,
    pub lane: usize,
    pub tid: usize,
    pub base_cycle: u64,
    pub pred_correct: bool,
    pub req: L1DPL2LoadReq,
}
pub const KEEP_ENTRY_EMPTY: KeepEntry = KeepEntry {
    valid: false,
    lane: 0,
    tid: 0,
    base_cycle: 0,
    pred_correct: false,
    req: L1DPL2LoadReq { space: 0,tid: 0, order: 0,
        phys_addr: 0,
        size: 0,
        idx: 0,
        is_frag1: false,
        memory_type: MEM_TYPE_CACHEABLE,
        want_refill: false,
        cflow_hint: 0,
        bank_map: DCACHE_BANK_MAP_EMPTY,
        use_bank_map: false,
        excl: false,
    },
};

/// One ICache/MMU/prefetch service entry (§§1.3-1.4). Shared pool of
/// 32 with per-class admission caps (IPF 8, DPF 16, IC 4, MMU 4;
/// §7.2 queue depths). `done` captures the fresh line/fault exactly
/// once; emission clears the entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct SvcEntry {
    pub valid: bool,
    pub kind: u8,
    pub id: usize,
    pub tid: usize,
    pub paddr: u64,
    pub size: u8,
    pub epoch: u64,
    pub dest: u8,
    pub source_id: usize,
    pub done: bool,
    pub fault: u16,
    pub data: CacheLineBytes,
    pub accept_cycle: u64,
    /// Merged into a live acquisition as a waiter (§§2.3/3.7):
    /// for a hint behind demand this is the late sample; for
    /// ICache/MMU it only marks the retained waiter. A merged
    /// waiter holds no service port until the fill lands.
    pub merged_waiting: bool,
    /// Hint waiting on its own acquisition (spec 2.2/3.7):
    /// the retained record is a waiter on the fill it
    /// allocated, not a new array operation, so it holds no
    /// service port while the fill is outstanding and
    /// arbitrates once for its capture grant when the fill
    /// lands. Unlike `merged_waiting` this is not a late
    /// sample: capture delivers normally.
    pub fill_waiting: bool,
}
pub const SVC_ENTRY_EMPTY: SvcEntry = SvcEntry {
    valid: false,
    kind: 0,
    id: 0,
    tid: 0,
    paddr: 0,
    size: 0,
    epoch: 0,
    dest: PF_DEST_PL2,
    source_id: 0,
    done: false,
    fault: 0,
    data: CACHE_LINE_ZERO,
    accept_cycle: 0,
    merged_waiting: false,
    fill_waiting: false,
};

/// One PTE A/D CAS entry (§3.6, queue depth 2, one shared engine).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct AdEntry {
    pub valid: bool,
    pub paddr: u64,
    pub expected_pte: u64,
    pub new_pte: u64,
    pub id: usize,
    pub done: bool,
    pub success: bool,
    pub fault: u16,
    pub accept_cycle: u64,
}
pub const AD_ENTRY_EMPTY: AdEntry = AdEntry {
    valid: false,
    paddr: 0,
    expected_pte: 0,
    new_pte: 0,
    id: 0,
    done: false,
    success: false,
    fault: 0,
    accept_cycle: 0,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct PfFbEntry {
    pub valid: bool,
    pub is_ipf: bool,
    pub source_id: usize,
    pub event: u8,
}
pub const PF_FB_EMPTY: PfFbEntry = PfFbEntry {
    valid: false,
    is_ipf: false,
    source_id: 0,
    event: 0,
};

/// Endpoint record (§6.2/§7.2: 8 records), keyed by the
/// acceptance classification: a mapped range order domain
/// plus ordering source, or the fallback seam key (normal
/// NC by page, device/IO one conservative domain per
/// class) for an unmapped span. A live record is never
/// displaced: a new endpoint waits for a free record.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct EpEntry {
    pub valid: bool,
    pub key: u64,
}
pub const EP_ENTRY_EMPTY: EpEntry = EpEntry {
    valid: false,
    key: 0,
};

/// Live order cut (§6.3) with PL2 accept-sequence watermarks.
/// At most one live entry per `(tid, id)`; the table capacity
/// is the `NUM_ORDER` parameter of `PL2CacheCL`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
pub struct OrderEntry {
    pub valid: bool,
    pub tid: usize,
    pub cut: u64,
    pub pred: u8,
    pub succ: u8,
    pub id: usize,
    pub nc_cut_seq: u64,
    pub write_cut: u64,
}
pub const ORDER_ENTRY_EMPTY: OrderEntry = OrderEntry {
    valid: false,
    tid: 0,
    cut: 0,
    pred: 0,
    succ: 0,
    id: 0,
    nc_cut_seq: 0,
    write_cut: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct PushEntry {
    pub valid: bool,
    pub line_addr: u64,
    pub line_data: CacheLineBytes,
    pub enq_cycle: u64,
    pub upd_cycle: u64,
    /// False only between a hit reserving the slot at accept
    /// and its data stage filling the line (accept+1); the
    /// push send grant waits for it so a stalled push never
    /// publishes a zero base after the resident copy leaves.
    pub data_ready: bool,
}

pub const PUSH_ENTRY_EMPTY: PushEntry = PushEntry {
    valid: false,
    line_addr: 0,
    line_data: CACHE_LINE_ZERO,
    enq_cycle: 0,
    upd_cycle: 0,
    data_ready: false,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct RespToken {
    pub tid: usize,
    pub order: u64,
    pub valid: bool,
    pub kind: u8,
    pub idx: usize,
    pub is_frag1: bool,
    pub cflow_hint: usize,
    pub data: u64,
    pub fault: u16,
    pub phys_addr: u64,
    pub size: u8,
    pub ready_cycle: u64,
    /// Allocation sequence: same-ready tie-break in the
    /// return queue (F12), replacing slot order so a
    /// rotating-cursor allocation cannot reorder equals.
    pub seq: u64,
    pub gate_wb: Option<usize>,
    pub gate_ok: bool,
    pub beat_data: [u8; 16],
    pub bank_map: [DcacheBankByte; 16],
    pub use_bank_map: bool,
    pub exok: bool,
    /// Hit-pipeline stage (TOK_STAGE_*); DONE for store/ack.
    pub stage: u8,
    /// Cycle at which the next hit stage advances.
    pub stage_due: u64,
    pub hit_index: usize,
    pub hit_way: usize,
    /// Captured/resolved line the byte-select stage reads;
    /// patch-maintained until emission.
    pub stage_line: CacheLineBytes,
    /// Transient/store overlay accumulated before resolve
    /// (accept-cycle merge and patches landing in TAG).
    pub merge_mask: u64,
    pub merge_data: CacheLineBytes,
    /// Refresh-push slot this hit reserved, filled at the
    /// data stage.
    pub push_slot: Option<usize>,
}

pub const RESP_TOKEN_EMPTY: RespToken = RespToken {
    tid: 0,
    order: 0,
    valid: false,
    kind: TOK_LOAD,
    idx: 0,
    is_frag1: false,
    cflow_hint: 0,
    data: 0,
    fault: 0,
    phys_addr: 0,
    size: 0,
    ready_cycle: 0,
    seq: 0,
    gate_wb: None,
    gate_ok: false,
    beat_data: DCACHE_BEAT_ZERO,
    bank_map: DCACHE_BANK_MAP_EMPTY,
    use_bank_map: false,
    exok: false,
    stage: TOK_STAGE_DONE,
    stage_due: 0,
    hit_index: 0,
    hit_way: 0,
    stage_line: CACHE_LINE_ZERO,
    merge_mask: 0,
    merge_data: CACHE_LINE_ZERO,
    push_slot: None,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct ArrInstallOp {
    index: usize,
    way: usize,
    tag: u64,
    data: CacheLineBytes,
    dirty: bool,
    shared: bool,
    wseq: u64,
}

/// Permission-state delta for one resident way; commit applies
/// it only while the way still holds `tag`, so a grant/update
/// staged before a same-tick replacement cannot mark the new
/// key Shared or dirty. Grant/update deltas order before a
/// same-tick merge (the merge they release sets UD after
/// them); a snoop final-state delta orders after it (the
/// merge ordered before the snoop decision, the retained
/// final state is the snoop's).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct SharedOp {
    index: usize,
    way: usize,
    tag: u64,
    shared: bool,
    dirty: bool,
    apply_dirty: bool,
    after_merge: bool,
}

const SHARED_OP_EMPTY: SharedOp = SharedOp {
    index: 0,
    way: 0,
    tag: 0,
    shared: false,
    dirty: false,
    apply_dirty: false,
    after_merge: false,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct ArrMergeOp {
    index: usize,
    way: usize,
    mask: u64,
    data: CacheLineBytes,
    wseq: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct PfTagOp {
    index: usize,
    way: usize,
    src: usize,
    is_ipf: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct SetWay {
    index: usize,
    way: usize,
}

/// Per-cycle array grant ledger (spec 2.2): one operation per
/// tag subbank RAM and per bank data RAM (way+sector) per
/// cycle. Requests for the same line coalesce into the one
/// granted operation (tag compare / sector read broadcast,
/// with at most one writer); a different line naming the
/// same RAM loses and retries next cycle. Service-port
/// counts are per cluster; only the write-capable subset
/// admits a write. The ledger is tick-local arbitration
/// state, rebuilt every cycle in rank order. Its arrays are
/// nested by the geometry coordinates -- tag/predictor
/// `[cluster][bank][subbank]`, data
/// `[cluster][bank][way][sector]`, service ports
/// `[cluster]` -- so they are sized exactly from the
/// C/K/U/ASSOC parameters (each dimension a direct
/// parameter, since derived array lengths cannot be
/// spelled) and geometries smaller and larger than the
/// spec organization (C2/K4/U2) neither fold distinct
/// RAMs together nor overflow.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct SchedLedger<const C: usize, const K: usize, const U: usize, const W: usize> {
    tag_valid: [[[bool; U]; K]; C],
    tag_line: [[[u64; U]; K]; C],
    tag_write: [[[bool; U]; K]; C],
    /// Exclusive tag claim (warm-shutdown scan of an empty
    /// set): no same-line coalescing, any other operation
    /// on the RAM conflicts.
    tag_exclusive: [[[bool; U]; K]; C],
    pred_claimed: [[[bool; U]; K]; C],
    data_valid: [[[[bool; 4]; W]; K]; C],
    data_line: [[[[u64; 4]; W]; K]; C],
    data_write: [[[[bool; 4]; W]; K]; C],
    svc_ports: [usize; C],
    svc_write_ports: [usize; C],
    /// Proceeded-despite-failed-claim count (spec 1/2.2 1RW):
    /// a caller that discards a claim result increments this
    /// if the claim failed, so a nonzero value is a second
    /// operation on one RAM in one cycle, not a deferral.
    onerw_violations: usize,
    tag_conflicts: usize,
    data_conflicts: usize,
    svc_deferrals: usize,
}

/// The grant ledger of one geometry instantiation.
type SchedLedgerFor<const C: usize, const K: usize, const U: usize, const W: usize> =
    SchedLedger<C, K, U, W>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct PL2StepDelta<
    const NUM_SETS: usize,
    const ASSOC: usize,
    const NUM_MSHRS: usize,
    const MAX_W: usize,
    const NUM_WB: usize,
    const NUM_NC: usize,
    const PUSH_DEPTH: usize,
    const N_RD: usize,
    const RESP_SLOTS: usize,
    const NUM_CLUSTERS: usize,
    const NUM_BANKS: usize,
    const NUM_SUBBANKS: usize,
    const TAG_ROWS: usize,
    const NUM_ORDER: usize,
> {
    arr_install: Option<ArrInstallOp>,
    arr_merge: Option<ArrMergeOp>,
    touch_count: usize,
    touches: [SetWay; 4],
    dirty_clear_count: usize,
    dirty_clears: [SetWay; 4],
    valid_clear_count: usize,
    valid_clears: [SetWay; 4],
    pres_d_set_count: usize,
    pres_d_sets: [SetWay; 4],
    pres_i_set_count: usize,
    pres_i_sets: [SetWay; 4],
    pres_d_clear_count: usize,
    pres_d_clears: [SetWay; 4],
    pres_i_clear_count: usize,
    pres_i_clears: [SetWay; 4],
    shared_op_count: usize,
    shared_ops: [SharedOp; PL2_SHARED_OPS],
    next_perm_join: [Option<PermUpdate>; PL2_PERM_JOIN_SLOTS],
    perm_join_joined_count: usize,
    perm_join_applied_count: usize,
    next_dvm: [DvmSlot; PL2_DVM_SLOTS],
    next_dvm_hold: [Option<ExtDvmReq>; 4],
    next_perm_upg: [PermUpgSlot; PL2_PERM_UPG_SLOTS],
    next_perm_upg_id_alloc: u16,
    next_snoop: [SnoopSlot; PL2_SNOOP_SLOTS],
    next_snoop_id_alloc: u16,
    next_snoop_seq: u64,
    pred_train_count: usize,
    pred_trains: [SetWay; 4],
    next_mshr: [MSHREntry<MAX_W>; NUM_MSHRS],
    next_resv: [[[[[ReservedWay; ASSOC]; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS],
    next_copyback_seq: u64,
    resv_acquire_count: usize,
    resv_stale_reject_count: usize,
    resv_revoke_count: usize,
    resv_wrap_drain_count: usize,
    victim_dirty_again_count: usize,
    txn_ready_count: usize,
    txn_replay_count: usize,
    txn_replay_select_count: usize,
    next_wb: [WbEntry; NUM_WB],
    next_nc: [NcSlot; NUM_NC],
    next_push: [PushEntry; PUSH_DEPTH],
    next_tok: [RespToken; RESP_SLOTS],
    next_mem_id_alloc: u16,
    next_rr_ptr: usize,
    next_nc_rr_tid: usize,
    set_wb_err: bool,
    set_drain_err: bool,
    prefer_unique_unique_count: usize,
    prefer_unique_shared_count: usize,
    next_held_loads: [Option<L1DPL2LoadReq>; N_RD],
    next_held_store: Option<L1DPL2StoreReq>,
    next_held_ctrl: Option<CacheCtrlCmd>,
    next_svc: [SvcEntry; 32],
    next_ad: [AdEntry; 2],
    next_pf_fb: [PfFbEntry; 8],
    next_nc_ep: [EpEntry; 8],
    next_order: [OrderEntry; NUM_ORDER],
    next_nc_seq: u64,
    next_write_seq: u64,
    next_async_wb: Option<AsyncFault>,
    next_async_merge: Option<AsyncFault>,
    pf_tag_set_count: usize,
    pf_tag_sets: [PfTagOp; 4],
    pf_tag_clear_count: usize,
    pf_tag_clears: [SetWay; 4],
    next_spec_cap: [[SpecCapture; PL2_SPEC_CAP_DEPTH]; N_RD],
    next_keeps: [KeepEntry; PL2_KEEP_DEPTH],
    next_ret_load: [Option<usize>; RESP_SLOTS],
    next_ret_store: [Option<usize>; RESP_SLOTS],
    next_ret_ack: [Option<usize>; RESP_SLOTS],
    next_tok_cursor: usize,
    next_tok_seq: u64,
    next_ret_rr_load: usize,
    next_ret_rr_store: usize,
    next_sched_rr_lane: usize,
    next_sched_rr_spec: usize,
    next_sched_rr_svc: usize,
    next_sched_load_losses: [u8; N_RD],
    next_sched_ctrl_losses: u8,
    next_sched_store_losses: u8,
    sched_onerw_violation_count: usize,
    sched_tag_conflict_count: usize,
    sched_data_conflict_count: usize,
    sched_svc_deferral_count: usize,
    sched_ret_cluster0_count: usize,
    sched_ret_cluster1_count: usize,
    sched_ret_nc_count: usize,
    crit_early_count: usize,
    next_endpoint_map: EndpointMap<16>,
    next_endpoint_cfg_refused: u64,
    next_ws_phase: u8,
    next_ws_set: usize,
    next_ws_pass_found: bool,
    next_ws_activity: bool,
    next_ws_done_pending: bool,
    next_ws_req_count: u64,
    next_ws_done_count: u64,
    next_ws_resume_count: u64,
    next_ws_refused_count: u64,
    next_ws_clean_count: u64,
    next_ws_withdraw_count: u64,
    next_ws_invalidate_count: u64,
    next_ws_pass_count: u64,
    /// Data-RAM sector read enables granted this cycle, per
    /// sector (spec 2.1); commit folds them into the probe
    /// counters. A fresh-line capture claims its consumed
    /// sectors in the grant ledger; the overlay beyond
    /// those sectors is forwarding and counts no enable.
    sector_rd_en: [u64; PL2_NUM_SECTORS],
}

#[ratchet::cl_pure]
pub mod pure {
    use super::{
        MSHREntry, PL2Waiter, Pl2SectorBytes, ALLOC_PREFETCH, ALLOC_WRITE, CLS_LOAD,
        PL2_NUM_SECTORS, PL2_SECTOR_BYTES, PL2_SECTOR_ZERO, PL2_WAITER_EMPTY,
        PUSH_ENQ_NONE, RESERVED_WAY_EMPTY, ST_ALLOCATED, VICTIM_SNAPSHOT_EMPTY,
    };
    use crate::cl::params::CACHE_BLK_SIZE;
    pub use crate::cl::pl2_flit::EndpointMap;
    use crate::cl::types::{
        CacheLineBytes, DcacheBankByte, CACHE_LINE_ZERO, CBO_CLEAN, CBO_INVAL_DESTRUCTIVE,
        DCACHE_BEAT_ZERO,
    };

    /// External maintenance form for a CBO command (spec
    /// 3.8/5.1): CLEAN cleans to the required point and may
    /// retain a Shared copy (CleanShared); FLUSH and plain
    /// INVAL (flush semantics, no destructive permission)
    /// clean and remove every copy (CleanInvalid); only an
    /// INVAL carrying explicit destructive permission may
    /// discard dirty bytes (MakeInvalid).
    pub fn maint_chi_op(cbo: u8) -> super::ChiReqOp {
        if cbo == CBO_CLEAN {
            super::ChiReqOp::CleanShared
        } else if cbo == CBO_INVAL_DESTRUCTIVE {
            super::ChiReqOp::MakeInvalid
        } else {
            super::ChiReqOp::CleanInvalid
        }
    }

    /// Copyback forms carry the authoritative dirty
    /// snapshot and a DBID data phase; maintenance/Evict
    /// records carry neither (spec 5.1/5.2).
    pub fn is_copyback_op(op: super::ChiReqOp) -> bool {
        op == super::ChiReqOp::WriteBackFull || op == super::ChiReqOp::WriteCleanFull
    }

    pub fn mshr_entry_empty<const MAX_W: usize>() -> MSHREntry<MAX_W> {
        MSHREntry {
            valid: false,
            state: ST_ALLOCATED,
            phase: super::TXN_PHASE_FREE,
            protected: false,
            line_addr: 0,
            index: 0,
            tag: 0,
            access_class: CLS_LOAD,
            mem_id: 0,
            fill_data: CACHE_LINE_ZERO,
            fill_state: super::CohState::Invalid,
            fill_state_valid: false,
            fault: 0,
            push_needed: false,
            push_done: false,
            push_enq_cycle: PUSH_ENQ_NONE,
            fill_done_cycle: 0,
            crit_mask: 0,
            crit_cycle: 0,
            num_waiters: 0,
            waiters: [PL2_WAITER_EMPTY; MAX_W],
            pf_kind: 0,
            pf_src: 0,
            pf_promoted: false,
            wseq: 0,
            resv: RESERVED_WAY_EMPTY,
            victim: VICTIM_SNAPSHOT_EMPTY,
        }
    }

    /// Entries protected for each of demand and writes (spec
    /// 2.3/7.2: `DemandReserve = WriteReserve = 2` of `M = 16`
    /// per bank, shared remainder 12). The flattened pool keeps
    /// the ratio at any size (128 -> 16 each, shared 96; the
    /// composed 8 -> 1 each, shared 6), with nonzero protected
    /// and shared capacities whenever the pool can hold them.
    pub fn reserve_each(num_mshrs: usize) -> usize {
        if num_mshrs < 3 {
            0
        } else {
            let r = num_mshrs.wrapping_div(8);
            let r = if r < 1 { 1 } else { r };
            let cap = num_mshrs.wrapping_sub(1).wrapping_div(2);
            if r > cap {
                cap
            } else {
                r
            }
        }
    }

    /// Reserve admission for a new transaction entry (spec 2.3):
    /// demand allocation must leave `WriteReserve` entries
    /// reachable by writes (free entries plus resident writes),
    /// write allocation likewise for `DemandReserve`, and a
    /// hint allocates only in the shared remainder (free entries
    /// beyond both reserves). A refused demand/write is
    /// retained by its caller and rechecked; a refused hint
    /// drops. Merging into a live entry never allocates.
    pub fn alloc_admitted(
        class: u8,
        free: usize,
        demand_occ: usize,
        write_occ: usize,
        num_mshrs: usize,
    ) -> bool {
        let each = reserve_each(num_mshrs);
        if class == ALLOC_PREFETCH {
            free > each.wrapping_mul(2)
        } else if class == ALLOC_WRITE {
            free > 0 && free.wrapping_add(demand_occ) > each
        } else {
            free > 0 && free.wrapping_add(write_occ) > each
        }
    }

    /// Exact replay of a load waiter (spec 2.3: a request that
    /// already owns a waiter needs no second waiter): same
    /// source, identity, order and selection. Destination
    /// (`want_refill`) merges into the live entry instead.
    pub fn waiter_replay_load(a: &PL2Waiter, b: &PL2Waiter) -> bool {
        if !a.is_load
            || !b.is_load
            || a.tid != b.tid
            || a.order != b.order
            || a.idx != b.idx
            || a.is_frag1 != b.is_frag1
            || a.phys_addr != b.phys_addr
            || a.size != b.size
            || a.use_bank_map != b.use_bank_map
        {
            return false;
        }
        let mut i = 0usize;
        while i < 16 {
            if a.bank_map[i].present != b.bank_map[i].present
                || a.bank_map[i].bankaddr != b.bank_map[i].bankaddr
            {
                return false;
            }
            i = i.wrapping_add(1);
        }
        true
    }

    /// Exact replay of a store waiter: same source, identity,
    /// order, mask, payload and response obligation. A split
    /// drain with a different mask/payload is a distinct waiter.
    pub fn waiter_replay_store(a: &PL2Waiter, b: &PL2Waiter) -> bool {
        if a.is_load
            || b.is_load
            || a.tid != b.tid
            || a.order != b.order
            || a.barrier != b.barrier
            || a.idx != b.idx
            || a.is_frag1 != b.is_frag1
            || a.drain_mask != b.drain_mask
            || a.resp_needed != b.resp_needed
        {
            return false;
        }
        let mut i = 0usize;
        while i < CACHE_BLK_SIZE {
            if a.line_data[i] != b.line_data[i] {
                return false;
            }
            i = i.wrapping_add(1);
        }
        true
    }

    pub fn line_addr_of(addr: u64) -> u64 {
        let mask: u64 = 63u64;
        addr & !mask
    }

    /// Internal line-key form (PL2 spec section 0/2.1): the
    /// CHI address space rides bit 63 of every internal
    /// address/line field, above PAWidth (50), so tag
    /// extraction carries it as one extra tag bit and every
    /// local comparison (tag, MSHR, victim, snoop, Sbuffer,
    /// push, waiter) compares the full key. The set index
    /// and byte offset are unchanged. This form never
    /// crosses a port: intake folds `space` in, emission
    /// splits it back out beside the clean PA.
    pub fn key_addr(space: u8, addr: u64) -> u64 {
        (addr & !(1u64 << 63)) | ((space as u64 & 1) << 63)
    }
    pub fn key_space(key: u64) -> u8 {
        (key >> 63) as u8
    }
    pub fn key_pa(key: u64) -> u64 {
        key & !(1u64 << 63)
    }

    pub fn byte_offset(addr: u64) -> usize {
        let mask: usize = 63usize;
        (addr as usize) & mask
    }

    pub fn extract_index(addr: u64, num_sets: usize) -> usize {
        (addr.wrapping_shr(6) as usize) & (num_sets.wrapping_sub(1))
    }

    pub fn extract_tag(addr: u64, index_bits: u32) -> u64 {
        addr.wrapping_shr(6u32.wrapping_add(index_bits))
    }

    pub fn line_addr_from(tag: u64, index: usize, index_bits: u32) -> u64 {
        tag.wrapping_shl(6u32.wrapping_add(index_bits)) | (index as u64).wrapping_shl(6)
    }


    /// Physical mapping (spec 2.1). The flat set index is
    /// `L mod NumSets` for line number `L = PA / B`; its low
    /// bits slice into cluster, bank and set-within-bank:
    /// `index = cluster + C * (bank + K * set)`, so the tag
    /// (`floor(L / NumSets)`) and every flat-index consumer
    /// (MSHR, delta ops, warm-shutdown scan) keep their exact
    /// legacy values. All geometry factors are powers of two.
    pub fn cluster_of(index: usize, num_clusters: usize) -> usize {
        index & num_clusters.wrapping_sub(1)
    }

    pub fn bank_of(index: usize, num_clusters: usize, num_banks: usize) -> usize {
        index.wrapping_shr(num_clusters.trailing_zeros()) & num_banks.wrapping_sub(1)
    }

    pub fn set_in_bank_of(index: usize, num_clusters: usize, num_banks: usize) -> usize {
        let shift = num_clusters
            .trailing_zeros()
            .wrapping_add(num_banks.trailing_zeros());
        index.wrapping_shr(shift)
    }

    /// Tag subbank (spec 2.1): `set_within_bank mod U`.
    pub fn subbank_of(
        index: usize,
        num_clusters: usize,
        num_banks: usize,
        num_subbanks: usize,
    ) -> usize {
        set_in_bank_of(index, num_clusters, num_banks) & num_subbanks.wrapping_sub(1)
    }

    /// Tag row within its subbank (spec 2.1):
    /// `floor(set_within_bank / U)`; the row holds all ways.
    pub fn tag_row_of(
        index: usize,
        num_clusters: usize,
        num_banks: usize,
        num_subbanks: usize,
    ) -> usize {
        set_in_bank_of(index, num_clusters, num_banks)
            .wrapping_shr(num_subbanks.trailing_zeros())
    }

    /// Inverse of the cluster/bank/set slice: the flat index.
    pub fn flat_index(
        cluster: usize,
        bank: usize,
        set: usize,
        num_clusters: usize,
        num_banks: usize,
    ) -> usize {
        cluster.wrapping_add(
            num_clusters.wrapping_mul(bank.wrapping_add(num_banks.wrapping_mul(set))),
        )
    }

    /// Sector containing a line byte offset (spec 2.1 bits 5:4
    /// at the default geometry).
    pub fn sector_of_offset(offset: usize) -> usize {
        offset.wrapping_shr(4)
    }

    /// Sectors selected by a 64-bit byte mask: one enable bit
    /// per sector holding at least one masked byte.
    pub fn sector_mask_of_byte_mask(mask: u64) -> u64 {
        let mut out = 0u64;
        let mut s = 0usize;
        while s < PL2_NUM_SECTORS {
            let lo = s.wrapping_mul(PL2_SECTOR_BYTES);
            let sector_bytes = mask.wrapping_shr(lo as u32) & 0xFFFF;
            if sector_bytes != 0 {
                out |= 1u64.wrapping_shl(s as u32);
            }
            s += 1;
        }
        out
    }

    /// Sectors selected by a scalar byte span.
    pub fn sector_mask_of_span(offset: usize, size: usize) -> u64 {
        sector_mask_of_byte_mask(span_mask(offset, size))
    }

    /// Sectors selected by a mapped (bank-map) beat: every
    /// present byte's sector, each enabled once.
    pub fn sector_mask_of_bank_map(bm: &[DcacheBankByte; 16]) -> u64 {
        let mut out = 0u64;
        let mut n = 0usize;
        while n < 16 {
            if bm[n].present {
                let off = n.wrapping_add(16usize.wrapping_mul(bm[n].bankaddr as usize));
                if off < CACHE_BLK_SIZE {
                    out |= 1u64.wrapping_shl(sector_of_offset(off) as u32);
                }
            }
            n += 1;
        }
        out
    }

    /// Sectors a load token selects: the scalar span plus, for
    /// a mapped access, every present bank-map byte.
    pub fn sector_mask_of_load(
        offset: usize,
        size: usize,
        use_bank_map: bool,
        bm: &[DcacheBankByte; 16],
    ) -> u64 {
        let mut out = sector_mask_of_span(offset, size);
        if use_bank_map {
            out |= sector_mask_of_bank_map(bm);
        }
        out
    }

    /// Read the selected sector RAMs of one way into a line;
    /// unselected sectors read as zero and their RAMs are not
    /// enabled. `PL2_SECTOR_MASK_ALL` is the full-line read.
    pub fn assemble_sectors(
        sectors: &[Pl2SectorBytes; PL2_NUM_SECTORS],
        sector_mask: u64,
    ) -> CacheLineBytes {
        let mut out = CACHE_LINE_ZERO;
        let mut s = 0usize;
        while s < PL2_NUM_SECTORS {
            if (sector_mask.wrapping_shr(s as u32) & 1) != 0 {
                let mut i = 0usize;
                while i < PL2_SECTOR_BYTES {
                    out[s.wrapping_mul(PL2_SECTOR_BYTES).wrapping_add(i)] = sectors[s][i];
                    i += 1;
                }
            }
            s += 1;
        }
        out
    }

    /// Split a full line into its sectors (full-line write:
    /// every sector RAM of the way is enabled).
    pub fn split_sectors(line: &CacheLineBytes) -> [Pl2SectorBytes; PL2_NUM_SECTORS] {
        let mut out = [PL2_SECTOR_ZERO; PL2_NUM_SECTORS];
        let mut s = 0usize;
        while s < PL2_NUM_SECTORS {
            let mut i = 0usize;
            while i < PL2_SECTOR_BYTES {
                out[s][i] = line[s.wrapping_mul(PL2_SECTOR_BYTES).wrapping_add(i)];
                i += 1;
            }
            s += 1;
        }
        out
    }

    /// One sector of a masked merge: masked bytes take the
    /// overlay value, the rest keep the resident sector. Only
    /// called for sectors the byte mask selects.
    pub fn merge_sector(
        sector: &Pl2SectorBytes,
        sector_idx: usize,
        mask: u64,
        over: &CacheLineBytes,
    ) -> Pl2SectorBytes {
        let mut out = *sector;
        let mut i = 0usize;
        while i < PL2_SECTOR_BYTES {
            let off = sector_idx.wrapping_mul(PL2_SECTOR_BYTES).wrapping_add(i);
            if (mask.wrapping_shr(off as u32) & 1) != 0 {
                out[i] = over[off];
            }
            i += 1;
        }
        out
    }

    /// Fold one cycle of sector enables into the probe
    /// counters (stateful-probe update RHS).
    pub fn sector_en_merged(
        cur: [u64; PL2_NUM_SECTORS],
        delta: [u64; PL2_NUM_SECTORS],
    ) -> [u64; PL2_NUM_SECTORS] {
        let mut out = cur;
        let mut s = 0usize;
        while s < PL2_NUM_SECTORS {
            out[s] = out[s].wrapping_add(delta[s]);
            s += 1;
        }
        out
    }

    pub fn extract_bytes(line: &CacheLineBytes, offset: usize, size: usize) -> u64 {
        let mut out = 0u64;
        let mut i = 0;
        while i < size && i < 8 && offset.wrapping_add(i) < CACHE_BLK_SIZE {
            out |= (line[offset.wrapping_add(i)] as u64).wrapping_shl(i.wrapping_mul(8) as u32);
            i += 1;
        }
        out
    }

    pub fn extract_beat_bytes(line: &CacheLineBytes, bm: &[DcacheBankByte; 16]) -> [u8; 16] {
        let mut out = DCACHE_BEAT_ZERO;
        let mut n = 0usize;
        while n < 16 {
            if bm[n].present {
                let off = n.wrapping_add(16usize.wrapping_mul(bm[n].bankaddr as usize));
                if off < CACHE_BLK_SIZE {
                    out[n] = line[off];
                }
            }
            n += 1;
        }
        out
    }

    pub fn scalar_to_line(data: u64, size: usize) -> CacheLineBytes {
        let mut out = CACHE_LINE_ZERO;
        let mut i = 0;
        while i < size && i < 8 {
            out[i] = (data.wrapping_shr(i.wrapping_mul(8) as u32) & 0xFF) as u8;
            i += 1;
        }
        out
    }

    pub fn merge_masked(base: &CacheLineBytes, mask: u64, over: &CacheLineBytes) -> CacheLineBytes {
        let mut out = *base;
        let mut i = 0;
        while i < CACHE_BLK_SIZE {
            if (mask.wrapping_shr(i as u32) & 1) != 0 {
                out[i] = over[i];
            }
            i += 1;
        }
        out
    }

    pub fn span_mask(offset: usize, size: usize) -> u64 {
        let mut mask = 0u64;
        let mut i = 0;
        while i < size && offset.wrapping_add(i) < CACHE_BLK_SIZE {
            mask |= 1u64.wrapping_shl(offset.wrapping_add(i) as u32);
            i += 1;
        }
        mask
    }

    pub fn scalar_to_line_at(data: u64, offset: usize, size: usize) -> CacheLineBytes {
        let mut out = CACHE_LINE_ZERO;
        let mut i = 0;
        while i < size && i < 8 && offset.wrapping_add(i) < CACHE_BLK_SIZE {
            out[offset.wrapping_add(i)] =
                (data.wrapping_shr(i.wrapping_mul(8) as u32) & 0xFF) as u8;
            i += 1;
        }
        out
    }

    /// Packed bank-map beat summary for exact NC issue:
    /// bits [7:0] present count, [15:8] lowest byte offset, [23:16] highest
    /// byte offset, bit 24 = present offsets form one gap-free span,
    /// bit 25 = a present offset lies outside the line (illegal map).
    pub fn nc_beat_info(bm: &[DcacheBankByte; 16]) -> u64 {
        let mut count = 0u64;
        let mut lo = 64usize;
        let mut hi = 0usize;
        let mut bad = false;
        let mut seen = 0u64;
        let mut n = 0usize;
        while n < 16 {
            if bm[n].present {
                let off = n.wrapping_add(16usize.wrapping_mul(bm[n].bankaddr as usize));
                count = count.wrapping_add(1);
                if off >= CACHE_BLK_SIZE {
                    bad = true;
                } else {
                    if off < lo {
                        lo = off;
                    }
                    if off > hi {
                        hi = off;
                    }
                    seen |= 1u64.wrapping_shl(off as u32);
                }
            }
            n += 1;
        }
        let mut contiguous = false;
        if count != 0 && !bad {
            contiguous = seen == span_mask(lo, hi.wrapping_sub(lo).wrapping_add(1));
        }
        let lo_out = if count == 0 { 0 } else { lo };
        count
            | (lo_out as u64).wrapping_shl(8)
            | (hi as u64).wrapping_shl(16)
            | if contiguous { 1u64.wrapping_shl(24) } else { 0 }
            | if bad { 1u64.wrapping_shl(25) } else { 0 }
    }

    /// §6.1 class validity: only 000/001/010/101/111 exist.
    pub fn mem_type_valid(mt: u8) -> bool {
        mt == 0 || mt == 1 || mt == 2 || mt == 5 || mt == 7
    }
    pub fn mem_type_device(mt: u8) -> bool {
        mt == 2 || mt == 5 || mt == 7
    }
    pub fn mem_type_strong_io(mt: u8) -> bool {
        mt == 2 || mt == 7
    }
    /// Fallback endpoint key for a span no platform range
    /// covers: normal NC by 4 KiB page so independent ranges
    /// overlap; device/IO one conservative domain per class.
    /// The class tag keeps NC pages distinct from the device
    /// domains. A mapped span keys by its range order domain
    /// instead (bit 63 set, never aliasing this seam).
    pub fn endpoint_key(paddr: u64, mt: u8) -> u64 {
        if mt == 1 {
            (paddr.wrapping_shr(12)).wrapping_shl(3) | 1
        } else {
            (mt as u64) & 7
        }
    }
    pub fn chi_order_of(mt: u8) -> u8 {
        if mt == 1 {
            0
        } else {
            3
        }
    }
    pub fn order_class_of(mt: u8) -> u8 {
        if mt == 1 {
            2
        } else {
            4
        }
    }

    pub fn plru_walk(bits: u32, levels: usize, assoc: usize) -> usize {
        let mut node = 0usize;
        let mut d = 0;
        while d < levels {
            let bit = (bits.wrapping_shr(node as u32) & 1) as usize;
            node = node.wrapping_mul(2).wrapping_add(1).wrapping_add(bit);
            d += 1;
        }
        node.wrapping_sub(assoc.wrapping_sub(1))
    }

    pub fn plru_touch_bits(mut bits: u32, way: usize, levels: usize) -> u32 {
        let mut node = 0usize;
        let mut level = 0;
        while level < levels {
            let shift = levels.wrapping_sub(1).wrapping_sub(level) as u32;
            let bit = way.wrapping_shr(shift) & 1;
            bits &= !(1u32.wrapping_shl(node as u32));
            bits |= ((1usize.wrapping_sub(bit)) as u32).wrapping_shl(node as u32);
            node = node.wrapping_mul(2).wrapping_add(1).wrapping_add(bit);
            level += 1;
        }
        bits
    }

    /// Predictor training on a verified demand hit (3.2), packed
    /// 6-bit entry valid|way|confidence; mirrors
    /// pl2_chi::pred_train_packed (CL purity requires the pure
    /// spelling inside CL bodies).
    pub fn pred_train_packed(entry: u8, verified_way: usize) -> u8 {
        let valid = entry & 0x20 != 0;
        let way = ((entry >> 2) & 0x7) as usize;
        let conf = entry & 0x3;
        if !valid {
            return 0x20 | (((verified_way as u8) & 0x7) << 2) | 1;
        }
        if way == verified_way {
            let c = if conf >= 3 { 3 } else { conf + 1 };
            0x20 | (((verified_way as u8) & 0x7) << 2) | c
        } else {
            0x20 | (((verified_way as u8) & 0x7) << 2) | 1
        }
    }

    /// Predictor index (spec 2.1/3.2): the predictor RAM is
    /// selected by the spec mapping slices of the physical
    /// line number -- cluster (`L mod C`, PA bit 6 at the
    /// spec geometry), bank within cluster (PA bits 8:7),
    /// tag subbank (PA bit 9) -- so a line trains and reads
    /// the predictor of its own tag subbank, never a folded
    /// neighbour. Only the remaining line-number bits (tag
    /// row and tag) fold by XOR into the predictor row
    /// width (`TAG_ROWS`). The result is the flat predictor
    /// index `cluster + C*(bank + K*(subbank + U*row))`,
    /// which the `*_of` slicing helpers invert exactly.
    /// Training and lookup share this one function.
    pub fn pred_index(
        line_addr: u64,
        num_clusters: usize,
        num_banks: usize,
        num_subbanks: usize,
        tag_rows: usize,
    ) -> usize {
        let l = line_addr.wrapping_shr(6);
        let cluster = (l & num_clusters.wrapping_sub(1) as u64) as usize;
        let bank = (l
            .wrapping_shr(num_clusters.trailing_zeros())
            & num_banks.wrapping_sub(1) as u64) as usize;
        let subbank = (l
            .wrapping_shr(
                num_clusters
                    .trailing_zeros()
                    .wrapping_add(num_banks.trailing_zeros()),
            )
            & num_subbanks.wrapping_sub(1) as u64) as usize;
        // Fold the line-number bits above the RAM-select
        // slices into the row width.
        let row_bits = tag_rows.trailing_zeros();
        let row_mask = tag_rows.wrapping_sub(1) as u64;
        let mut x = l.wrapping_shr(
            num_clusters
                .trailing_zeros()
                .wrapping_add(num_banks.trailing_zeros())
                .wrapping_add(num_subbanks.trailing_zeros()),
        );
        let mut acc = 0u64;
        if row_bits != 0 {
            while x != 0 {
                acc ^= x & row_mask;
                x = x.wrapping_shr(row_bits);
            }
        }
        let row = (acc & row_mask) as usize;
        flat_index(
            cluster,
            bank,
            subbank.wrapping_add(num_subbanks.wrapping_mul(row)),
            num_clusters,
            num_banks,
        )
    }

    /// Stored transaction local phase (spec 3.10) of one
    /// entry: the phase field itself for a live entry,
    /// FREE for an unallocated one. The phase is never
    /// derived from the fill-data substate; READY and
    /// REPLAY are stored phases in their own right.
    pub fn txn_phase(valid: bool, phase: u8) -> u8 {
        if valid {
            phase
        } else {
            super::TXN_PHASE_FREE
        }
    }

    /// Predicted way from a packed entry (3.2): only a valid
    /// entry at or above Threshold (2) selects sectors; below it
    /// the verified path is selected. Way field is 3 bits, so a
    /// prediction names a way only when ASSOC <= 8.
    pub fn pred_predict_packed(entry: u8) -> Option<usize> {
        if entry & 0x20 != 0 && (entry & 0x3) >= 2 {
            Some(((entry >> 2) & 0x7) as usize)
        } else {
            None
        }
    }

    /// Stable coherence state from the shared/dirty bits
    /// (spec 5.1): SC/SD versus UC/UD for a valid way.
    pub fn coh_state_of(shared: bool, dirty: bool) -> super::CohState {
        match (shared, dirty) {
            (true, true) => super::CohState::SharedDirty,
            (true, false) => super::CohState::SharedClean,
            (false, true) => super::CohState::UniqueDirty,
            (false, false) => super::CohState::UniqueClean,
        }
    }

    /// Cluster of a set index at one geometry (spec 2.1:
    /// `L mod C`, PA bit 6 at the spec geometry).
    pub fn sched_cluster_geom(index: usize, num_clusters: usize) -> usize {
        cluster_of(index, num_clusters)
    }
    /// Bank within the cluster at one geometry (spec 2.1:
    /// PA bits 8:7 at the spec geometry).
    pub fn sched_bank_geom(index: usize, num_clusters: usize, num_banks: usize) -> usize {
        bank_of(index, num_clusters, num_banks)
    }
    /// Tag subbank RAM identity at one geometry (spec
    /// 2.1/2.2): the cluster, bank and subbank fields packed
    /// low-to-high, in `0..C*K*U`; higher index bits are
    /// the tag row inside that RAM. Correct for geometries
    /// smaller and larger than the spec organization: no
    /// folding of distinct RAMs, no overflow past the
    /// ledger arrays sized from the same parameters.
    pub fn sched_tag_ram_geom(
        index: usize,
        num_clusters: usize,
        num_banks: usize,
        num_subbanks: usize,
    ) -> usize {
        let sub = subbank_of(index, num_clusters, num_banks, num_subbanks);
        sched_cluster_geom(index, num_clusters)
            .wrapping_add(
                num_clusters.wrapping_mul(sched_bank_geom(index, num_clusters, num_banks)),
            )
            .wrapping_add(num_clusters.wrapping_mul(num_banks).wrapping_mul(sub))
    }
    /// Cluster of a set index at the spec geometry
    /// (`PL2_CLUSTERS` x `PL2_BANKS_PER_CLUSTER` x
    /// `PL2_TAG_SUBBANKS_PER_BANK`).
    pub fn sched_cluster(index: usize) -> usize {
        sched_cluster_geom(index, super::PL2_CLUSTERS)
    }
    /// Bank within the cluster at the spec geometry.
    pub fn sched_bank(index: usize) -> usize {
        sched_bank_geom(index, super::PL2_CLUSTERS, super::PL2_BANKS_PER_CLUSTER)
    }
    /// Tag subbank RAM identity at the spec geometry; the
    /// `num_sets` argument is retained for callers that
    /// name their set count, and a geometry under the spec
    /// RAM count folds to the RAMs that exist there. The
    /// scheduler itself uses `sched_tag_ram_geom` with the
    /// instantiation geometry.
    pub fn sched_tag_ram(index: usize, num_sets: usize) -> usize {
        if num_sets < 16 {
            return index & num_sets.wrapping_sub(1);
        }
        sched_tag_ram_geom(
            index,
            super::PL2_CLUSTERS,
            super::PL2_BANKS_PER_CLUSTER,
            super::PL2_TAG_SUBBANKS_PER_BANK,
        )
    }
    /// Sector mask (16-byte sectors, spec 2.1) of a byte mask.
    pub fn sched_sector_mask(mask: u64) -> usize {
        let mut out = 0usize;
        let mut sec = 0usize;
        while sec < 4 {
            if mask.wrapping_shr(sec.wrapping_mul(16) as u32) & 0xFFFF != 0 {
                out |= 1usize.wrapping_shl(sec as u32);
            }
            sec += 1;
        }
        out
    }
    /// Sector mask of a scalar span at `offset` of `size` bytes.
    pub fn sched_span_sectors(offset: usize, size: usize) -> usize {
        if size == 0 {
            return 0;
        }
        sched_sector_mask(span_mask(offset, size))
    }
    /// Sector mask of a bank-mapped beat: the sectors its
    /// present lanes name.
    pub fn sched_beat_sectors(bm: &[DcacheBankByte; 16]) -> usize {
        let mut out = 0usize;
        let mut n = 0usize;
        while n < 16 {
            if bm[n].present {
                out |= 1usize.wrapping_shl((bm[n].bankaddr & 3) as u32);
            }
            n += 1;
        }
        out
    }
    /// Bank data RAM identity at one geometry (spec 2.1):
    /// one RAM per bank, way and sector, in
    /// `0..C*K*ASSOC*4`; the set within the bank is its
    /// row, so different rows of one RAM still conflict.
    pub fn sched_data_ram_geom(
        index: usize,
        num_clusters: usize,
        num_banks: usize,
        assoc: usize,
        way: usize,
        sector: usize,
    ) -> usize {
        let bank_id = sched_cluster_geom(index, num_clusters)
            .wrapping_mul(num_banks)
            .wrapping_add(sched_bank_geom(index, num_clusters, num_banks));
        let way = if way < assoc { way } else { assoc.wrapping_sub(1) };
        bank_id
            .wrapping_mul(assoc)
            .wrapping_add(way)
            .wrapping_mul(4)
            .wrapping_add(sector & 3)
    }
    /// Bank data RAM identity at the spec geometry with a
    /// 16-way envelope (the scheduler itself uses
    /// `sched_data_ram_geom` with the instantiation
    /// geometry and associativity).
    pub fn sched_data_ram(index: usize, way: usize, sector: usize) -> usize {
        sched_data_ram_geom(
            index,
            super::PL2_CLUSTERS,
            super::PL2_BANKS_PER_CLUSTER,
            16,
            way,
            sector,
        )
    }

    /// Whether `ram` is among the first `count` entries of
    /// a scheduler RAM list (prerequisite subbanks an aged
    /// claim must not block).
    pub fn sched_ram_listed(ram: usize, rams: &[usize], count: usize) -> bool {
        let mut i = 0usize;
        while i < count && i < rams.len() {
            if rams[i] == ram {
                return true;
            }
            i += 1;
        }
        false
    }

    /// Rotating-priority distance of return source
    /// `source` among `sources` sources from cursor `rr`
    /// (spec 4.2): smaller wins an equal-ready tie.
    pub fn ret_rotation(source: usize, sources: usize, rr: usize) -> usize {
        (source.wrapping_add(sources).wrapping_sub(rr % sources)) % sources
    }

    /// Load-return winner comparison (spec 4.2): ready age
    /// first, then rotating source priority, then kind
    /// (token before MSHR waiter within one cluster), then
    /// scan order within the kind. This is the global form
    /// of per-cluster candidate selection: each source's
    /// candidate is its minimum-ready, earliest-scanned
    /// entry, and the winner is the minimum over sources,
    /// so no per-cluster candidate array is spelled from
    /// the cluster count.
    pub fn ret_better(
        ready: u64,
        rot: usize,
        kind: usize,
        scan: usize,
        win_ready: u64,
        win_rot: usize,
        win_kind: usize,
        win_scan: usize,
    ) -> bool {
        ready < win_ready
            || (ready == win_ready
                && (rot < win_rot
                    || (rot == win_rot
                        && (kind < win_kind
                            || (kind == win_kind && scan < win_scan)))))
    }

    /// Victim rank (3.3, mirrors pl2_chi::victim_rank): invalid,
    /// clean without L1 copies, dirty without L1 copies, clean
    /// with copies, dirty with copies.
    pub fn victim_rank(valid: bool, dirty: bool, any_presence: bool) -> usize {
        if !valid {
            0
        } else if !dirty && !any_presence {
            1
        } else if dirty && !any_presence {
            2
        } else if !dirty {
            3
        } else {
            4
        }
    }

    /// Section 3.3 victim choice by presence rank over
    /// unreserved ways only: an invalid unreserved way
    /// first, then a clean way without L1 copies, then
    /// the other ways without L1 copies, then the rest;
    /// the tree pseudo-LRU choice breaks ties inside the
    /// best eligible group present. `None` when every way
    /// is reserved: the acquisition waits or revokes a
    /// lower-priority prefetch reservation (3.3).
    pub fn victim_way(
        bits: u32,
        levels: usize,
        assoc: usize,
        valid: &[bool],
        dirty: &[bool],
        pres_i: &[bool],
        pres_d: &[bool],
        reserved: &[bool],
    ) -> Option<usize> {
        let mut best_rank = 5usize;
        let mut w = 0;
        while w < assoc {
            if !reserved[w] {
                let rank = victim_rank(valid[w], dirty[w], pres_i[w] || pres_d[w]);
                if rank < best_rank {
                    best_rank = rank;
                }
            }
            w += 1;
        }
        if best_rank == 5 {
            return None;
        }
        // Tree walk: at each node prefer the pseudo-LRU child subtree
        // when it contains an eligible best-group way, else take the other.
        let mut node = 0usize;
        let mut d = 0;
        while d < levels {
            let bit = (bits.wrapping_shr(node as u32) & 1) as usize;
            let pref = node.wrapping_mul(2).wrapping_add(1).wrapping_add(bit);
            let other = node.wrapping_mul(2).wrapping_add(2).wrapping_sub(bit);
            let span = 1usize.wrapping_shl(levels.wrapping_sub(d.wrapping_add(1)) as u32);
            let level_base = (1usize.wrapping_shl(d.wrapping_add(1) as u32)).wrapping_sub(1);
            let base = pref.wrapping_sub(level_base).wrapping_mul(span);
            let mut pref_any = false;
            let mut i = base;
            while i < base.wrapping_add(span) && i < assoc {
                if !reserved[i] {
                    let rank = victim_rank(valid[i], dirty[i], pres_i[i] || pres_d[i]);
                    if rank == best_rank {
                        pref_any = true;
                        break;
                    }
                }
                i += 1;
            }
            node = if pref_any { pref } else { other };
            d += 1;
        }
        Some(node.wrapping_sub(assoc.wrapping_sub(1)))
    }
}

#[cl_component]
pub struct PL2CacheCL<
    const NUM_SETS: usize = 2048,
    const ASSOC: usize = 8,
    const NUM_MSHRS: usize = 128,
    const MAX_W: usize = 8,
    const NUM_WB: usize = 8,
    const NUM_NC: usize = 16,
    const PUSH_DEPTH: usize = 8,
    const N_RD: usize = DCACHE_READ_PORTS,
    const L2_LAT: usize = L2_HIT_LAT,
    const RESP_SLOTS: usize = 64,
    // Cluster/bank organization (spec 2.1/7.1): clusters `C`,
    // banks per cluster `K`, sets per bank `D`, tag subbanks
    // per bank `U`, tag rows per subbank `D / U`. Defaults are
    // the spec 1 MiB geometry; `NUM_SETS = C * K * D` and
    // `SETS_PER_BANK = U * TAG_ROWS` are refused otherwise in
    // `construct` (derived array dimensions cannot be spelled
    // in const generics, so they are explicit parameters,
    // as in ICacheV2CL bank geometry).
    const NUM_CLUSTERS: usize = 2,
    const NUM_BANKS: usize = 4,
    const SETS_PER_BANK: usize = 256,
    const NUM_SUBBANKS: usize = 2,
    const TAG_ROWS: usize = 128,
    // Live order-cut table capacity (§6.3): one cut per hart
    // in the composed form, so the default covers sixteen
    // concurrent harts/cuts; a full table backpressures
    // `order_req` instead of dropping a cut.
    const NUM_ORDER: usize = 16,
> {
    // Tag / metadata / data storage, organized by the spec
    // 2.1 physical mapping. Tag and per-way metadata live in
    // tag-subbank RAMs indexed
    // [cluster][bank][subbank][tag row][way] (the row holds
    // all ways); data lives in one RAM per way and sector
    // indexed [cluster][bank][set in bank][way][sector],
    // the data row being the set within the bank. Flat set
    // indices elsewhere slice into these coordinates with
    // the `pure::*_of` mapping helpers, so tags and flat
    // indices keep their legacy values exactly.
    #[state(default = [[[[[false; ASSOC]; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS])]
    pub state_valid: [[[[[bool; ASSOC]; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS],
    #[state(default = [[[[[0; ASSOC]; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS])]
    pub state_tag: [[[[[u64; ASSOC]; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS],
    #[state(default = [[[[[PL2_SECTOR_ZERO; PL2_NUM_SECTORS]; ASSOC]; SETS_PER_BANK]; NUM_BANKS]; NUM_CLUSTERS])]
    pub state_data:
        [[[[[Pl2SectorBytes; PL2_NUM_SECTORS]; ASSOC]; SETS_PER_BANK]; NUM_BANKS]; NUM_CLUSTERS],
    #[state(default = [[[[[false; ASSOC]; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS])]
    pub state_dirty: [[[[[bool; ASSOC]; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS],
    /// Shared permission bit (spec 5.1): with valid/dirty this
    /// is the stable SC/SD vs UC/UD distinction. Only a Unique
    /// copy permits local modification.
    #[state(default = [[[[[false; ASSOC]; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS])]
    pub state_shared: [[[[[bool; ASSOC]; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS],
    #[state(default = [[[[0; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS])]
    pub state_repl_bits: [[[[u32; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS],
    /// Write sequence that last dirtied each way (§6.3 order cuts).
    #[state(default = [[[[[0; ASSOC]; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS])]
    pub state_line_wseq: [[[[[u64; ASSOC]; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS],
    /// Installed-prefetch provenance (§3.7): source + unused until
    /// first demand use or replacement.
    #[state(default = [[[[[false; ASSOC]; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS])]
    pub state_pf_tag_valid:
        [[[[[bool; ASSOC]; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS],
    #[state(default = [[[[[0; ASSOC]; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS])]
    pub state_pf_tag_src: [[[[[usize; ASSOC]; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS],
    #[state(default = [[[[[false; ASSOC]; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS])]
    pub state_pf_tag_ipf: [[[[[bool; ASSOC]; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS],
    // Inclusive presence bits (2.4): 2 bits/line, 32 Kibit at the
    // production geometry. D is set before a refill push can be
    // accepted, I before an ICache fill/prefetch response can be
    // accepted; each clears only on back-invalidation ack or
    // proof of absence. A silent L1 replacement leaves the bit
    // set (conservative false positive).
    #[state(default = [[[[[false; ASSOC]; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS])]
    pub state_pres_i: [[[[[bool; ASSOC]; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS],
    #[state(default = [[[[[false; ASSOC]; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS])]
    pub state_pres_d: [[[[[bool; ASSOC]; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS],
    // Way predictor (3.2): packed 6-bit entries, one RAM per
    // tag subbank [cluster][bank][subbank][row]. The RAM is
    // selected by the spec mapping slices of the line number
    // (cluster/bank/subbank) and only the remaining bits
    // fold by XOR into the row width (`pure::pred_index`),
    // so training and lookup touch the predictor of the
    // line's own tag subbank.
    #[state(default = [[[[0; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS])]
    pub state_pred: [[[[u8; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS],
    /// Reserved-way table (spec 2.3/3.3): one record per
    /// physical way; `valid` marks a live reservation,
    /// `generation` retains the last issued generation
    /// after release. Separate metadata beside the tag
    /// row in the same cluster/bank/subbank/row
    /// coordinates, as the spec organization states.
    #[state(default = [[[[[RESERVED_WAY_EMPTY; ASSOC]; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS])]
    pub state_resv: [[[[[ReservedWay; ASSOC]; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS],
    /// Per-way dirty generation: bumped by every dirtying
    /// merge and dirty install, so a victim/clean snapshot
    /// names exactly the dirty bytes it owns and a later
    /// write is a different obligation (spec 3.3).
    #[state(default = [[[[[0; ASSOC]; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS])]
    pub state_dirty_gen: [[[[[u8; ASSOC]; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS],
    /// Copyback identity allocator (spec 2.3 victim
    /// record), allocated at snapshot capture.
    #[state(default = 1)]
    pub state_copyback_seq: u64,
    /// Reserved-way discipline accounting (debug probes):
    /// acquisitions, stale-generation install rejects,
    /// prefetch reservation revocations, acquisition
    /// attempts held by the generation wrap drain, and
    /// victims dirtied again after reservation.
    #[probe(state, layer = "debug", default = 0)]
    pub state_resv_acquire_count: ProbeState<u64>,
    #[probe(state, layer = "debug", default = 0)]
    pub state_resv_stale_reject_count: ProbeState<u64>,
    #[probe(state, layer = "debug", default = 0)]
    pub state_resv_revoke_count: ProbeState<u64>,
    #[probe(state, layer = "debug", default = 0)]
    pub state_resv_wrap_drain_count: ProbeState<u64>,
    #[probe(state, layer = "debug", default = 0)]
    pub state_victim_dirty_again_count: ProbeState<u64>,
    /// Stored-phase transition accounting (debug probes):
    /// SELECT->READY promotions (including the same-cycle
    /// promotion of an uncontested issue), SETTLE->REPLAY
    /// entries on a lost reservation, and REPLAY->SELECT
    /// protected re-selections. The design does not read
    /// the probe state.
    #[probe(state, layer = "debug", default = 0)]
    pub state_txn_ready_count: ProbeState<u64>,
    #[probe(state, layer = "debug", default = 0)]
    pub state_txn_replay_count: ProbeState<u64>,
    #[probe(state, layer = "debug", default = 0)]
    pub state_txn_replay_select_count: ProbeState<u64>,

    // Miss / writeback / uncached / refill-push / response-token tables.
    #[state(default = [MSHREntry { valid: false, state: ST_ALLOCATED, phase: TXN_PHASE_FREE, protected: false, line_addr: 0, index: 0, tag: 0, access_class: CLS_LOAD, mem_id: 0, fill_data: CACHE_LINE_ZERO, fill_state: CohState::Invalid, fill_state_valid: false, fault: 0, push_needed: false, push_done: false, push_enq_cycle: PUSH_ENQ_NONE, fill_done_cycle: 0, crit_mask: 0, crit_cycle: 0, num_waiters: 0, waiters: [PL2_WAITER_EMPTY; MAX_W], pf_kind: 0, pf_src: 0, pf_promoted: false, wseq: 0, resv: RESERVED_WAY_EMPTY, victim: VICTIM_SNAPSHOT_EMPTY }; NUM_MSHRS])]
    pub state_mshr: [MSHREntry<MAX_W>; NUM_MSHRS],
    #[state(default = [WB_ENTRY_EMPTY; NUM_WB])]
    pub state_wb_buf: [WbEntry; NUM_WB],
    #[state(default = [NC_SLOT_EMPTY; NUM_NC])]
    pub state_nc_slot: [NcSlot; NUM_NC],
    #[state(default = [PUSH_ENTRY_EMPTY; PUSH_DEPTH])]
    pub state_push_q: [PushEntry; PUSH_DEPTH],
    #[state(default = [RESP_TOKEN_EMPTY; RESP_SLOTS])]
    pub state_resp_tok: [RespToken; RESP_SLOTS],
    #[state(default = [SVC_ENTRY_EMPTY; 32])]
    pub state_svc: [SvcEntry; 32],
    #[state(default = [AD_ENTRY_EMPTY; 2])]
    pub state_ad: [AdEntry; 2],
    #[state(default = [PF_FB_EMPTY; 8])]
    pub state_pf_fb: [PfFbEntry; 8],
    #[state(default = [EP_ENTRY_EMPTY; 8])]
    pub state_nc_ep: [EpEntry; 8],
    /// Platform NC endpoint map (§§1.5/6.1): config state,
    /// empty at reset so every NC span takes the exact
    /// fallback seam. Ranges install only while no NC
    /// slot, endpoint record or NC intake is live; a
    /// refused configure (live NC, invalid or overlapping
    /// range, map full) is counted and leaves the map
    /// unchanged, so a new range can never displace a live
    /// ordering obligation (§6.2).
    #[state(default = EndpointMap::EMPTY)]
    pub state_endpoint_map: EndpointMap<16>,
    #[state(default = 0)]
    pub state_endpoint_cfg_refused: u64,
    #[state(default = [ORDER_ENTRY_EMPTY; NUM_ORDER])]
    pub state_order: [OrderEntry; NUM_ORDER],
    #[state(default = 1)]
    pub state_nc_seq: u64,
    #[state(default = 1)]
    pub state_write_seq: u64,
    /// Independent platform-fault capacity per detection site (§3.9).
    #[state(default = None)]
    pub state_async_wb: Option<AsyncFault>,
    #[state(default = None)]
    pub state_async_merge: Option<AsyncFault>,

    // Bookkeeping cursors & sticky error flags.
    #[state(default = 0)]
    pub state_mem_id_alloc: u16,
    #[state(default = 0)]
    pub state_rr_ptr: usize,
    /// Fair-rotation cursor for the NC scheduler (§6.2): the
    /// hart after the last issued NC slot starts the next
    /// selection, so one hart cannot monopolize issue.
    #[state(default = 0)]
    pub state_nc_rr_tid: usize,
    #[probe(state, layer = "debug", default = false)]
    pub state_wb_err_sticky: ProbeState<bool>,
    #[probe(state, layer = "debug", default = false)]
    pub state_drain_err_sticky: ProbeState<bool>,
    /// SnpPreferUnique final-action outcomes (spec 5.3 policy:
    /// Unique only with grant, no L1 presence, no held
    /// write/upgrade; otherwise Shared).
    #[probe(state, layer = "debug", default = 0)]
    pub state_prefer_unique_unique_action: ProbeState<u64>,
    #[probe(state, layer = "debug", default = 0)]
    pub state_prefer_unique_shared_action: ProbeState<u64>,
    /// Data-RAM sector enables (spec 2.1), per sector: read
    /// enables granted to hit capture and full-line captures
    /// (victim/maintenance/warm-shutdown), write enables at
    /// install (full line) and masked merge (selected
    /// sectors only). Debug observability for the sector
    /// organization; design logic never reads them.
    #[probe(state, layer = "debug", default = [0; PL2_NUM_SECTORS])]
    pub state_sector_rd_en: ProbeState<[u64; PL2_NUM_SECTORS]>,
    #[probe(state, layer = "debug", default = [0; PL2_NUM_SECTORS])]
    pub state_sector_wr_en: ProbeState<[u64; PL2_NUM_SECTORS]>,
    #[state(default = 0)]
    pub state_cycle: u64,
    // Warm-shutdown sequencer (spec 6.4): phase, scan set
    // cursor, per-pass found/activity flags, held done
    // emission, and exact event counters. One set scans per
    // cycle; the drain predicate is a reduction over the
    // registered table-valid bits (rare path).
    #[state(default = WS_IDLE)]
    pub state_ws_phase: u8,
    #[state(default = 0)]
    state_ws_set: usize,
    #[state(default = false)]
    state_ws_pass_found: bool,
    #[state(default = false)]
    state_ws_activity: bool,
    #[state(default = false)]
    state_ws_done_pending: bool,
    #[state(default = 0)]
    pub state_ws_req_count: u64,
    #[state(default = 0)]
    pub state_ws_done_count: u64,
    #[state(default = 0)]
    pub state_ws_resume_count: u64,
    #[state(default = 0)]
    pub state_ws_refused_count: u64,
    /// Retained-clean captures (an errored clean retries, so
    /// attempts can exceed dirty lines).
    #[state(default = 0)]
    pub state_ws_clean_count: u64,
    #[state(default = 0)]
    pub state_ws_withdraw_count: u64,
    #[state(default = 0)]
    pub state_ws_invalidate_count: u64,
    #[state(default = 0)]
    pub state_ws_pass_count: u64,

    // Held Layer-1 backpressured intake slots (zero-drop).
    #[state(default = [None; N_RD])]
    state_held_loads: [Option<L1DPL2LoadReq>; N_RD],
    #[state(default = None)]
    state_held_store: Option<L1DPL2StoreReq>,
    #[state(default = None)]
    state_held_ctrl: Option<CacheCtrlCmd>,
    // Snoop/back-invalidation slots (spec 5.3) and the internal
    // identity allocator for victim/maintenance withdrawals.
    #[state(default = [SNOOP_SLOT_EMPTY; PL2_SNOOP_SLOTS])]
    pub state_snoop: [SnoopSlot; PL2_SNOOP_SLOTS],
    #[state(default = [DVM_SLOT_EMPTY; PL2_DVM_SLOTS])]
    pub state_dvm: [DvmSlot; PL2_DVM_SLOTS],
    #[state(default = [PERM_UPG_SLOT_EMPTY; PL2_PERM_UPG_SLOTS])]
    pub state_perm_upg: [PermUpgSlot; PL2_PERM_UPG_SLOTS],
    /// Joined returned-state reports for absent lines
    /// (spec 5.1, see `PermUpdate`): at most one per line,
    /// applied at the fill install or folded into a live
    /// MSHR fill state, superseded by a snoop final state,
    /// a matched grant, a retained clean or maintenance.
    #[state(default = [None; PL2_PERM_JOIN_SLOTS])]
    pub state_perm_join: [Option<PermUpdate>; PL2_PERM_JOIN_SLOTS],
    /// Joined-report accounting: accepted into the buffer
    /// (including same-line coalesce) and applied to a
    /// resident line, MSHR fill or install.
    #[probe(state, layer = "debug", default = 0)]
    pub state_perm_join_joined: ProbeState<u64>,
    #[probe(state, layer = "debug", default = 0)]
    pub state_perm_join_applied: ProbeState<u64>,
    /// CleanUnique identity allocator: nonzero, fresh on
    /// every (re-)request, never reused while live.
    #[state(default = 1)]
    state_perm_upg_id_alloc: u16,
    /// DVM parts held while every slot is live (a part joining
    /// a live identity never waits for a free slot).
    #[state(default = [None; 4])]
    state_dvm_hold: [Option<ExtDvmReq>; 4],
    #[state(default = 1)]
    state_snoop_id_alloc: u16,
    #[state(default = 1)]
    state_snoop_seq: u64,
    /// Captured speculative lookups per fast lane (spec 1.1) and
    /// keeps held in confirmed service until intake accepts them.
    #[state(default = [[SPEC_CAPTURE_EMPTY; PL2_SPEC_CAP_DEPTH]; N_RD])]
    pub state_spec_cap: [[SpecCapture; PL2_SPEC_CAP_DEPTH]; N_RD],
    #[state(default = [KEEP_ENTRY_EMPTY; PL2_KEEP_DEPTH])]
    pub state_keeps: [KeepEntry; PL2_KEEP_DEPTH],
    /// Age-ordered return queues (spec 4.2): token slots per
    /// channel sorted by `(ready_cycle, seq)` at insertion,
    /// so route reads the head. Exactly the pre-split scan
    /// order, registered instead of rescanned at emission.
    #[state(default = [None; RESP_SLOTS])]
    pub state_ret_load: [Option<usize>; RESP_SLOTS],
    #[state(default = [None; RESP_SLOTS])]
    pub state_ret_store: [Option<usize>; RESP_SLOTS],
    #[state(default = [None; RESP_SLOTS])]
    pub state_ret_ack: [Option<usize>; RESP_SLOTS],
    /// Rotating response-token allocation cursor (F12):
    /// allocation scans for the first free slot at or after
    /// the cursor and advances past the allocated slot, so
    /// slot reuse rotates instead of always taking the
    /// lowest free slot.
    #[state(default = 0)]
    pub state_tok_cursor: usize,
    #[state(default = 0)]
    pub state_tok_seq: u64,
    /// Rotating return-source priority (spec 4.2): class
    /// 0 token, 1 NC, 2 MSHR waiter; equal ready ages pick
    /// the first class at or after the cursor, and a grant
    /// advances the cursor past the winner. One per channel
    /// (load/store budgets are independent).
    #[state(default = 0)]
    pub state_ret_rr_load: usize,
    #[state(default = 0)]
    pub state_ret_rr_store: usize,
    /// Rotating equal-rank source cursors (spec 2.2): fast
    /// load lanes, speculative lanes and service classes each
    /// start arbitration after the last granted source.
    #[state(default = 0)]
    pub state_sched_rr_lane: usize,
    #[state(default = 0)]
    pub state_sched_rr_spec: usize,
    #[state(default = 0)]
    pub state_sched_rr_svc: usize,
    /// Eligible grant losses per held fast lane / maintenance
    /// command (spec 2.2): at AgeLimit the work enters rank 2
    /// and claims before ordinary rank-3 work.
    #[state(default = [0; N_RD])]
    pub state_sched_load_losses: [u8; N_RD],
    #[state(default = 0)]
    pub state_sched_ctrl_losses: u8,
    /// Eligible grant losses of the held store/drain (spec
    /// 2.2): at AgeLimit it enters rank 2 and claims before
    /// aged service work, so an aged-service stream naming
    /// its subbank cannot starve the drain. Saturates at
    /// 255 like the lane/maintenance counters; resets when
    /// the store channel empties.
    #[state(default = 0)]
    pub state_sched_store_losses: u8,
    /// 1RW violations (spec 1/2.2): operations that proceeded
    /// on a tag/data RAM after their ledger claim failed.
    /// Deferrals do not count; this must stay zero.
    #[probe(state, layer = "debug", default = 0)]
    pub state_sched_1rw_violations: ProbeState<u64>,
    /// Scheduler accounting (spec 2.2/4.2): losing tag/data
    /// grants, service-port deferrals, and load returns
    /// selected per cluster / from the uncached engine.
    #[probe(state, layer = "debug", default = 0)]
    pub state_sched_tag_conflicts: ProbeState<u64>,
    #[probe(state, layer = "debug", default = 0)]
    pub state_sched_data_conflicts: ProbeState<u64>,
    #[probe(state, layer = "debug", default = 0)]
    pub state_sched_svc_deferrals: ProbeState<u64>,
    #[probe(state, layer = "debug", default = 0)]
    pub state_sched_ret_cluster0: ProbeState<u64>,
    #[probe(state, layer = "debug", default = 0)]
    pub state_sched_ret_cluster1: ProbeState<u64>,
    #[probe(state, layer = "debug", default = 0)]
    pub state_sched_ret_nc: ProbeState<u64>,
    /// Load waiters returned from a critical beat before
    /// the full line landed (spec 3.4).
    #[probe(state, layer = "debug", default = 0)]
    pub state_crit_early_count: ProbeState<u64>,

    // Layer-1 pending buffers (`vis = bypass`).
    #[pending(vis = bypass)]
    pending_load_reqs: PendingBatch<L1DPL2LoadReq, N_RD>,
    #[pending(vis = bypass)]
    pending_store_req: Pending<L1DPL2StoreReq>,
    #[pending(vis = bypass)]
    pending_ctrl_cmd: Pending<CacheCtrlCmd>,
    #[pending(vis = bypass)]
    pending_mem_resp: Pending<PL2MemResp>,
    #[pending(vis = bypass)]
    pending_chi_done: Pending<WireTxnDone>,
    #[pending(vis = bypass)]
    pending_chi_crit: Pending<WireCritBeat>,
    #[pending(vis = bypass)]
    pending_ic_req: Pending<ICacheMemReq>,
    #[pending(vis = bypass)]
    pending_mmu_req: Pending<MMUPL2Req>,
    #[pending(vis = bypass)]
    pending_ad_write: Pending<MMUADWrite>,
    #[pending(vis = bypass)]
    pending_ipf_req: Pending<PrefetchReq>,
    #[pending(vis = bypass)]
    pending_dpf_req: Pending<PrefetchReq>,
    #[pending(vis = bypass)]
    pending_order_req: Pending<OrderReq>,
    #[pending(vis = bypass)]
    pending_ext_snoop: Pending<ExtSnoopReq>,
    #[pending(vis = bypass)]
    pending_snoop_ack: Pending<SnoopInvAck>,
    #[pending(vis = bypass)]
    pending_ic_ack: Pending<IcInvAck>,
    #[pending(vis = bypass)]
    pending_release_ack: Pending<ReleaseAck>,
    #[pending(vis = bypass)]
    pending_ext_dvm: PendingBatch<ExtDvmReq, 4>,
    #[pending(vis = bypass)]
    pending_dvm_tlbi_complete: Pending<usize>,
    #[pending(vis = bypass)]
    pending_dvm_ic_ack: Pending<ICacheFlushAck>,
    #[pending(vis = bypass)]
    pending_perm_grant: Pending<PermUpgradeGrant>,
    #[pending(vis = bypass)]
    pending_perm_update: Pending<PermUpdate>,
    #[pending(vis = bypass)]
    pending_endpoint_cfg: Pending<EndpointRange>,
    #[pending(vis = bypass)]
    pending_spec_offer: PendingBatch<Pl2LookupOffer, N_RD>,
    #[pending(vis = bypass)]
    pending_spec_resolve: PendingBatch<Pl2Resolve, N_RD>,
    #[pending(vis = bypass)]
    pending_ws_req: Pending<bool>,
    #[pending(vis = bypass)]
    pending_ws_resume: Pending<bool>,

    // Staged commit delta.
    #[pending]
    next_step:
        Pending<
            PL2StepDelta<
                NUM_SETS,
                ASSOC,
                NUM_MSHRS,
                MAX_W,
                NUM_WB,
                NUM_NC,
                PUSH_DEPTH,
                N_RD,
                RESP_SLOTS,
                NUM_CLUSTERS,
                NUM_BANKS,
                NUM_SUBBANKS,
                TAG_ROWS,
                NUM_ORDER,
            >,
        >,

    // Caller outputs.
    #[caller]
    pub l1d_pl2_load_resp: Caller<L1DPL2LoadResp, ()>,
    #[caller]
    pub l1d_pl2_store_resp: Caller<L1DPL2StoreResp, ()>,
    #[caller]
    pub pl2_refill_push: Caller<PL2RefillPush, ()>,
    /// Legacy flat memory port: standalone/TB binding only.
    /// The composed CPU leaves it unbound and routes demand
    /// miss/writeback/NC through `chi_txn_req` (sole external
    /// wire, spec 5.1/6.1); `chi_demand_wire` selects.
    #[caller]
    pub pl2_mem_req: Caller<PL2MemReq, ()>,
    /// Demand transaction issue to the CHI RN-F adapter
    /// (spec 5.1/5.2/6.1): ReadClean/ReadUnique/MakeUnique
    /// fill, WriteBackFull/WriteCleanFull copyback,
    /// CleanShared/CleanInvalid/MakeInvalid maintenance,
    /// Evict clean-victim drop, exact-size
    /// ReadNoSnp/WriteNoSnp. `owner_id` is the PL2 mem-id
    /// correlating the MSHR/writeback/NC slot; the adapter
    /// returns exactly one `chi_txn_done` echoing it, with
    /// RetryAck/PCrd and DBID data phase internal. Issue
    /// refusal at the adapter (link down, slot/queue full,
    /// same-line hazard) is backpressure at this caller or
    /// in the adapter stash, never a dropped demand; a
    /// malformed shape returns an error completion.
    #[caller]
    pub chi_txn_req: Caller<WireTxnReq, ()>,
    #[caller]
    pub cache_ctrl_ack: Caller<CacheCtrlAck, ()>,
    #[caller]
    pub ic_mem_resp: Caller<ICacheMemResp, ()>,
    #[caller]
    pub mmu_pl2_resp: Caller<MMUPL2Resp, ()>,
    #[caller]
    pub mmu_pl2_ad_resp: Caller<MMUADResp, ()>,
    #[caller]
    pub ic_prefetch_push: Caller<IcPrefetchPush, ()>,
    #[caller]
    pub ipf_feedback: Caller<PrefetchFeedback, ()>,
    #[caller]
    pub dpf_feedback: Caller<PrefetchFeedback, ()>,
    #[caller]
    pub order_done: Caller<OrderDone, ()>,
    #[caller]
    pub async_fault: Caller<AsyncFault, ()>,
    /// Spec 1.2 snoop invalidation to L1DCache.
    #[caller]
    pub snoop_inv_req: Caller<SnoopInvReq, ()>,
    /// Spec 1.2 back-invalidation to ICache.
    #[caller]
    pub ic_inv_req: Caller<IcInvReq, ()>,
    /// Spec 1.2 release event to CacheCtrl for the LSQ.
    #[caller]
    pub release_event: Caller<ReleaseEvent, ()>,
    /// External snoop completion to the CHI adapter seam.
    #[caller]
    pub ext_snoop_resp: Caller<ExtSnoopResp, ()>,
    /// CleanUnique upgrade request to the CHI adapter seam
    /// (contract on `PermUpgradeReq`).
    #[caller]
    pub perm_upgrade_req: Caller<PermUpgradeReq, ()>,
    /// DVM participant: TLBI barrier request by tid (MMU
    /// spec 3.6 `tlbi_req`).
    #[caller]
    pub dvm_tlbi_req: Caller<usize, ()>,
    /// DVM participant: ICache invalidation flush.
    #[caller]
    pub dvm_ic_flush_req: Caller<ICacheFlushReq, ()>,
    /// DVM participant: branch-predictor (BTB) flush; the
    /// port has no ack, acceptance completes the participant.
    #[caller]
    pub dvm_bp_flush_req: Caller<BTBFlushReq, ()>,
    /// DVM completion to the CHI adapter seam, after both
    /// parts and the selected participant finish (5.3).
    #[caller]
    pub ext_dvm_resp: Caller<ExtDvmResp, ()>,
    /// Spec 1.1 `pl2_return_hint` optional pulse (4.2).
    #[caller]
    pub pl2_return_hint: Caller<Pl2ReturnHint, ()>,
    /// Undrained-store probes (freshness): synchronous reads of the
    /// L1D Sbuffer/held intake and the bridge store queue. Bound in
    /// the composed CPU; unbound in standalone PL2 block tests,
    /// where no younger store structure exists.
    #[caller]
    pub l1d_undrained_probe: Caller<u64, UndrainedProbeResp>,
    #[caller]
    pub bridge_undrained_probe: Caller<u64, UndrainedProbeResp>,
    /// Warm-shutdown completion (spec 6.4): exactly one
    /// emission per accepted request, after dirty state is
    /// cleaned and private copies are withdrawn; held while
    /// the sink is not ready, offers stay stopped until
    /// `warm_shutdown_resume`.
    #[caller]
    pub warm_shutdown_done: Caller<(), ()>,

    // Derived constants.
    pub index_bits: u32,
    pub assoc_levels: usize,
    pub mem_id_mask: u16,
    pub wb_prio_threshold: usize,
    /// Demand routing select (elaboration config, survives
    /// reset): true routes demand miss/writeback/NC through
    /// the CHI wire seam and never touches `pl2_mem_req`;
    /// false is the standalone legacy memory port.
    pub chi_demand_wire: bool,
}

impl<
        const NUM_SETS: usize,
        const ASSOC: usize,
        const NUM_MSHRS: usize,
        const MAX_W: usize,
        const NUM_WB: usize,
        const NUM_NC: usize,
        const PUSH_DEPTH: usize,
        const N_RD: usize,
        const L2_LAT: usize,
        const RESP_SLOTS: usize,
    const NUM_CLUSTERS: usize,
    const NUM_BANKS: usize,
    const SETS_PER_BANK: usize,
    const NUM_SUBBANKS: usize,
    const TAG_ROWS: usize,
    const NUM_ORDER: usize,
    >
    PL2CacheCL<
        NUM_SETS,
        ASSOC,
        NUM_MSHRS,
        MAX_W,
        NUM_WB,
        NUM_NC,
        PUSH_DEPTH,
        N_RD,
        L2_LAT,
        RESP_SLOTS,
        NUM_CLUSTERS,
        NUM_BANKS,
        SETS_PER_BANK,
        NUM_SUBBANKS,
        TAG_ROWS,
        NUM_ORDER,
    >
{
    pub fn construct() -> Self {
        assert!(NUM_SETS.is_power_of_two(), "PL2: NUM_SETS must be pow2");
        // Cluster/bank geometry (spec 2.1/7.1): factors are
        // powers of two and quotients integral; an
        // inconsistent geometry is refused, never silently
        // remapped.
        assert!(
            NUM_CLUSTERS.is_power_of_two()
                && NUM_BANKS.is_power_of_two()
                && SETS_PER_BANK.is_power_of_two()
                && NUM_SUBBANKS.is_power_of_two()
                && TAG_ROWS.is_power_of_two(),
            "PL2: cluster/bank geometry factors must be pow2"
        );
        assert!(
            NUM_SETS == NUM_CLUSTERS * NUM_BANKS * SETS_PER_BANK,
            "PL2: NUM_SETS ({NUM_SETS}) must equal NUM_CLUSTERS*NUM_BANKS*SETS_PER_BANK"
        );
        assert!(
            SETS_PER_BANK == NUM_SUBBANKS * TAG_ROWS,
            "PL2: SETS_PER_BANK ({SETS_PER_BANK}) must equal NUM_SUBBANKS*TAG_ROWS"
        );
        assert!(
            PL2_NUM_SECTORS * PL2_SECTOR_BYTES == CACHE_BLK_SIZE,
            "PL2: sectors must tile the line"
        );
        assert!(ASSOC.is_power_of_two(), "PL2: ASSOC must be pow2");
        assert!(L2_LAT >= L1_HIT_LAT, "I7: L2_LAT >= L1_HIT_LAT");
        assert!(NUM_MSHRS >= 2 && NUM_WB >= 2 && NUM_NC >= 2 && PUSH_DEPTH >= 2 && NUM_ORDER >= 1);
        assert!(
            MAX_W >= 1 && RESP_SLOTS >= 1 && N_RD >= 1,
            "PL2: shared and protected capacities must be nonzero (spec 7.2)"
        );
        let index_bits = NUM_SETS.trailing_zeros();
        let assoc_levels = ASSOC.trailing_zeros() as usize;
        let id_pool = NUM_MSHRS + NUM_WB + NUM_NC;
        let id_bits = (id_pool - 1).next_power_of_two().trailing_zeros().max(1);
        let mem_id_mask = (1u16.wrapping_shl(id_bits)).wrapping_sub(1);
        let wb_prio_threshold = NUM_WB / 2;
        Self::cl_new(
            index_bits,
            assoc_levels,
            mem_id_mask,
            wb_prio_threshold,
            false,
        )
    }

    /// Composed form: demand miss/writeback/NC issue on the
    /// CHI wire seam (`chi_txn_req`/`chi_txn_done`); the
    /// legacy `pl2_mem_req` port is never driven.
    pub fn construct_demand_wire() -> Self {
        let mut s = Self::construct();
        s.chi_demand_wire = true;
        s
    }

    /// Host-side per-byte-lane freshest view of `line_addr`
    /// `(line_data, byte_cover_mask)` including evicted writeback-buffer lines,
    /// resident arrays, STORE-class MSHR waiters, and held store intake.
    /// Read-only (no PLRU touch, no state mutation).
    pub fn peek_fresh(&self, line_addr: u64) -> Option<(CacheLineBytes, u64)> {
        self.peek_fresh_in_space(0, line_addr)
    }
    /// `peek_fresh` in one CHI address space (section 0).
    pub fn peek_fresh_in_space(
        &self,
        space: u8,
        line_addr: u64,
    ) -> Option<(CacheLineBytes, u64)> {
        let la = pure::key_addr(space, line_addr & !(CACHE_BLK_SIZE as u64 - 1));
        let index = ((la >> 6) as usize) & (NUM_SETS - 1);
        let tag = la >> (6 + self.index_bits);

        let mut data = CACHE_LINE_ZERO;
        let mut cover = 0u64;

        // 1. Evicted dirty lines awaiting memory writeback (oldest resident layer).
        for wb in &self.state_wb_buf {
            if wb.valid && wb.line_addr == la && pure::is_copyback_op(wb.chi_op) {
                data = wb.line_data;
                cover = u64::MAX;
                break;
            }
        }

        // 2. Resident PL2 data arrays (newer than any earlier eviction).
        for w in 0..ASSOC {
            if self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] && self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] == tag {
                data = pure::assemble_sectors(&self.state_data[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::set_in_bank_of(index, NUM_CLUSTERS, NUM_BANKS)][w], PL2_SECTOR_MASK_ALL);
                cover = u64::MAX;
                break;
            }
        }

        let apply_mask =
            |dst: &mut CacheLineBytes, cov: &mut u64, src: &CacheLineBytes, mask: u64| {
                if mask == 0 {
                    return;
                }
                for i in 0..CACHE_BLK_SIZE {
                    if ((mask >> i) & 1) != 0 {
                        dst[i] = src[i];
                    }
                }
                *cov |= mask;
            };

        // 3. STORE-class MSHR waiters (accepted; merged at fill install).
        for m in &self.state_mshr {
            if !m.valid || m.line_addr != la || m.access_class != CLS_STORE {
                continue;
            }
            let nw = m.num_waiters.min(MAX_W);
            for wi in 0..nw {
                let w = &m.waiters[wi];
                if !w.is_load {
                    apply_mask(&mut data, &mut cover, &w.line_data, w.drain_mask);
                }
            }
        }

        // 4. Held backpressured store intake (youngest PL2-side store).
        if let Some(st) = self.state_held_store {
            if st.memory_type == MEM_TYPE_CACHEABLE
                && (st.phys_addr & !(CACHE_BLK_SIZE as u64 - 1)) == la
            {
                if st.line_mask != 0 {
                    apply_mask(&mut data, &mut cover, &st.line_data, st.line_mask);
                } else if st.cbo_type == CBO_ZERO {
                    data = CACHE_LINE_ZERO;
                    cover = u64::MAX;
                } else if st.cbo_type == CBO_NONE {
                    let off = (st.phys_addr as usize) & (CACHE_BLK_SIZE - 1);
                    let sz = (st.size as usize).min(8);
                    for i in 0..sz {
                        if off + i < CACHE_BLK_SIZE {
                            data[off + i] = ((st.data >> (i * 8)) & 0xFF) as u8;
                            cover |= 1u64 << (off + i);
                        }
                    }
                }
            }
        }

        if cover != 0 {
            Some((data, cover))
        } else {
            None
        }
    }

    /// Host/TB stable coherence state of a resident line
    /// (spec 5.1); Invalid when absent.
    pub fn peek_coh_state(&self, line_addr: u64) -> CohState {
        self.peek_coh_state_in_space(0, line_addr)
    }
    /// `peek_coh_state` in one CHI address space (section 0).
    pub fn peek_coh_state_in_space(&self, space: u8, line_addr: u64) -> CohState {
        let la = pure::key_addr(space, line_addr & !(CACHE_BLK_SIZE as u64 - 1));
        let index = ((la >> 6) as usize) & (NUM_SETS - 1);
        let tag = la >> (6 + self.index_bits);
        for w in 0..ASSOC {
            if self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] && self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] == tag {
                return match (self.state_shared[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w], self.state_dirty[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w]) {
                    (true, true) => CohState::SharedDirty,
                    (true, false) => CohState::SharedClean,
                    (false, true) => CohState::UniqueDirty,
                    (false, false) => CohState::UniqueClean,
                };
            }
        }
        CohState::Invalid
    }

    /// Host/TB peek of one resident way by flat set index,
    /// slicing into cluster/bank/subbank/tag-row coordinates
    /// (spec 2.1). Read-only.
    pub fn peek_way_valid(&self, index: usize, way: usize) -> bool {
        self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)]
            [pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)]
            [pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)]
            [pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][way]
    }

    pub fn peek_way_tag(&self, index: usize, way: usize) -> u64 {
        self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)]
            [pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)]
            [pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)]
            [pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][way]
    }

    pub fn peek_way_dirty(&self, index: usize, way: usize) -> bool {
        self.state_dirty[pure::cluster_of(index, NUM_CLUSTERS)]
            [pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)]
            [pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)]
            [pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][way]
    }

    pub fn peek_way_pres_d(&self, index: usize, way: usize) -> bool {
        self.state_pres_d[pure::cluster_of(index, NUM_CLUSTERS)]
            [pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)]
            [pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)]
            [pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][way]
    }

    pub fn peek_way_pres_i(&self, index: usize, way: usize) -> bool {
        self.state_pres_i[pure::cluster_of(index, NUM_CLUSTERS)]
            [pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)]
            [pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)]
            [pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][way]
    }

    /// Full-line peek: assembles every sector of the way.
    pub fn peek_way_line(&self, index: usize, way: usize) -> CacheLineBytes {
        pure::assemble_sectors(
            &self.state_data[pure::cluster_of(index, NUM_CLUSTERS)]
                [pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)]
                [pure::set_in_bank_of(index, NUM_CLUSTERS, NUM_BANKS)][way],
            PL2_SECTOR_MASK_ALL,
        )
    }

    /// Host/TB peek of the reserved-way record of one way
    /// by flat set index, in cluster/bank/subbank/tag-row
    /// coordinates beside the tag row. Read-only.
    pub fn peek_way_resv(&self, index: usize, way: usize) -> ReservedWay {
        self.state_resv[pure::cluster_of(index, NUM_CLUSTERS)]
            [pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)]
            [pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)]
            [pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][way]
    }

    /// Host/TB peek of one way's dirty generation by flat
    /// set index. Read-only.
    pub fn peek_way_dirty_gen(&self, index: usize, way: usize) -> u8 {
        self.state_dirty_gen[pure::cluster_of(index, NUM_CLUSTERS)]
            [pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)]
            [pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)]
            [pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][way]
    }

    /// Predictor entry by flat predictor index
    /// (`pure::pred_index`: cluster/bank/subbank slices plus
    /// folded row; see `state_pred`).
    pub fn peek_pred_row(&self, row: usize) -> u8 {
        self.state_pred[pure::cluster_of(row, NUM_CLUSTERS)]
            [pure::bank_of(row, NUM_CLUSTERS, NUM_BANKS)]
            [pure::subbank_of(row, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)]
            [pure::tag_row_of(row, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)]
    }

    /// Predictor entry a line trains and reads (spec
    /// 2.1/3.2): the entry in its own tag subbank's
    /// predictor RAM at the folded row. Read-only.
    pub fn peek_pred_for_line(&self, line_addr: u64) -> u8 {
        self.peek_pred_row(pure::pred_index(
            line_addr,
            NUM_CLUSTERS,
            NUM_BANKS,
            NUM_SUBBANKS,
            TAG_ROWS,
        ))
    }

    /// Host/TB coherent 8-byte update for Svadu A/D CAS writes (`mmu_pl2_ad_write`):
    /// updates any matching resident PL2 line, writeback buffer entry, or STORE MSHR waiter.
    pub fn patch_word(&mut self, paddr: u64, val: u64) {
        self.patch_word_in_space(0, paddr, val)
    }
    /// `patch_word` in one CHI address space (section 0).
    pub fn patch_word_in_space(&mut self, space: u8, paddr: u64, val: u64) {
        let pa = pure::key_addr(space, paddr & !0x7u64);
        let la = pa & !(CACHE_BLK_SIZE as u64 - 1);
        let off = (pa - la) as usize;
        let index = ((la >> 6) as usize) & (NUM_SETS - 1);
        let tag = la >> (6 + self.index_bits);
        let bytes = val.to_le_bytes();

        for wb in &mut self.state_wb_buf {
            if wb.valid && wb.line_addr == la && pure::is_copyback_op(wb.chi_op) {
                wb.line_data[off..off + 8].copy_from_slice(&bytes);
            }
        }
        for w in 0..ASSOC {
            if self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] && self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] == tag {
                let sector = pure::sector_of_offset(off);
                self.state_data[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::set_in_bank_of(index, NUM_CLUSTERS, NUM_BANKS)][w][sector]
                    [off - sector * PL2_SECTOR_BYTES..off - sector * PL2_SECTOR_BYTES + 8]
                    .copy_from_slice(&bytes);
                self.state_dirty[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] = true;
                self.state_shared[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] = false;
                let gen = self.next_dirty_gen(
                    index,
                    w,
                    &self.state_wb_buf,
                    &self.state_mshr,
                );
                self.state_dirty_gen[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] = gen;
            }
        }
        for m in &mut self.state_mshr {
            if !m.valid || m.line_addr != la {
                continue;
            }
            if m.state >= ST_FILL_DONE {
                m.fill_data[off..off + 8].copy_from_slice(&bytes);
            }
            let nw = m.num_waiters.min(MAX_W);
            for wi in 0..nw {
                let w = &mut m.waiters[wi];
                if !w.is_load && ((w.drain_mask >> off) & 0xFF) != 0 {
                    w.line_data[off..off + 8].copy_from_slice(&bytes);
                }
            }
        }
        // A5: staged consumers must not publish the pre-patch word.
        for pe in &mut self.state_push_q {
            if pe.valid && pe.line_addr == la {
                pe.line_data[off..off + 8].copy_from_slice(&bytes);
            }
        }
        for t in &mut self.state_resp_tok {
            if t.valid
                && t.kind == TOK_LOAD
                && t.fault == 0
                && (t.phys_addr & !(CACHE_BLK_SIZE as u64 - 1)) == la
            {
                let word_mask = 0xFFu64 << off;
                let mut word_line = CACHE_LINE_ZERO;
                word_line[off..off + 8].copy_from_slice(&bytes);
                if t.stage == TOK_STAGE_TAG {
                    t.merge_data = pure::merge_masked(&t.merge_data, word_mask, &word_line);
                    t.merge_mask |= word_mask;
                } else {
                    t.stage_line = pure::merge_masked(&t.stage_line, word_mask, &word_line);
                    if t.stage == TOK_STAGE_CAPTURED {
                        t.merge_mask &= !word_mask;
                    }
                }
                let poff = (t.phys_addr as usize) & (CACHE_BLK_SIZE - 1);
                let mut i = 0usize;
                while i < t.size as usize && i < 8 {
                    let bo = poff + i;
                    if bo >= off && bo < off + 8 {
                        let b = bytes[bo - off];
                        t.data = (t.data & !(0xFFu64 << (i * 8))) | ((b as u64) << (i * 8));
                    }
                    i += 1;
                }
                if t.use_bank_map {
                    let mut n = 0usize;
                    while n < 16 {
                        if t.bank_map[n].present {
                            let bo = n + 16 * t.bank_map[n].bankaddr as usize;
                            if bo >= off && bo < off + 8 {
                                t.beat_data[n] = bytes[bo - off];
                            }
                        }
                        n += 1;
                    }
                }
            }
        }
        for sv in &mut self.state_svc {
            if sv.valid && sv.done && (sv.paddr & !(CACHE_BLK_SIZE as u64 - 1)) == la {
                sv.data[off..off + 8].copy_from_slice(&bytes);
            }
        }
    }
}

#[cl_impl]
impl<
        const NUM_SETS: usize,
        const ASSOC: usize,
        const NUM_MSHRS: usize,
        const MAX_W: usize,
        const NUM_WB: usize,
        const NUM_NC: usize,
        const PUSH_DEPTH: usize,
        const N_RD: usize,
        const L2_LAT: usize,
        const RESP_SLOTS: usize,
    const NUM_CLUSTERS: usize,
    const NUM_BANKS: usize,
    const SETS_PER_BANK: usize,
    const NUM_SUBBANKS: usize,
    const TAG_ROWS: usize,
    const NUM_ORDER: usize,
    >
    PL2CacheCL<
        NUM_SETS,
        ASSOC,
        NUM_MSHRS,
        MAX_W,
        NUM_WB,
        NUM_NC,
        PUSH_DEPTH,
        N_RD,
        L2_LAT,
        RESP_SLOTS,
        NUM_CLUSTERS,
        NUM_BANKS,
        SETS_PER_BANK,
        NUM_SUBBANKS,
        TAG_ROWS,
        NUM_ORDER,
    >
{
    fn snoop_free_slots(&self) -> usize {
        let mut free = 0usize;
        let mut i = 0;
        while i < PL2_SNOOP_SLOTS {
            if !self.state_snoop[i].valid {
                free = free.wrapping_add(1);
            }
            i += 1;
        }
        free
    }

    /// Allocate an internal withdrawal slot (victim/maintenance).
    /// Identity skips the no-ack sentinel and every live identity.
    fn alloc_internal_snoop(
        &self,
        snoops: &mut [SnoopSlot; PL2_SNOOP_SLOTS],
        id_alloc: &mut u16,
        seq_alloc: &mut u64,
        kind: u8,
        line_addr: u64,
        backinv_i: bool,
        backinv_d: bool,
    ) -> bool {
        let mut free: Option<usize> = None;
        let mut i = 0;
        while i < PL2_SNOOP_SLOTS {
            if snoops[i].valid && snoops[i].line_addr == line_addr {
                return false;
            }
            if !snoops[i].valid && free.is_none() {
                free = Some(i);
            }
            i += 1;
        }
        let Some(fi) = free else { return false };
        let mut id = *id_alloc;
        loop {
            if id == RELEASE_ID_NONE {
                id = 1;
            }
            let mut used = false;
            let mut j = 0;
            while j < PL2_SNOOP_SLOTS {
                if snoops[j].valid && snoops[j].snoop_id == id {
                    used = true;
                }
                j += 1;
            }
            if !used {
                break;
            }
            id = id.wrapping_add(1);
        }
        *id_alloc = id.wrapping_add(1);
        let seq = *seq_alloc;
        *seq_alloc = seq_alloc.wrapping_add(1);
        snoops[fi] = SnoopSlot {
            valid: true,
            seq,
            kind,
            stage: SNOOP_STAGE_WAIT_ACK,
            line_addr,
            snoop_id: id,
            ack_i: !backinv_i,
            ack_d: !backinv_d,
            backinv_i,
            backinv_d,
            ..SNOOP_SLOT_EMPTY
        };
        true
    }

    fn snoop_blocked(&self, snoops: &[SnoopSlot; PL2_SNOOP_SLOTS], line_addr: u64) -> bool {
        let mut i = 0;
        while i < PL2_SNOOP_SLOTS {
            if snoops[i].valid && snoops[i].line_addr == line_addr {
                return true;
            }
            i += 1;
        }
        false
    }

    /// A same-line snoop past its order point (decision
    /// taken, or an internal withdrawal): a local merge/CAS
    /// now would modify the copy behind a final state the
    /// snoop already fixed, so the write holds until the
    /// slot frees and rechecks (spec 5.4). A snoop still at
    /// its order point does not block: a merge this cycle
    /// orders before it and enters its decision.
    fn snoop_decided_blocked(&self, snoops: &[SnoopSlot; PL2_SNOOP_SLOTS], line_addr: u64) -> bool {
        let mut i = 0;
        while i < PL2_SNOOP_SLOTS {
            if snoops[i].valid
                && snoops[i].line_addr == line_addr
                && !(snoops[i].kind == SNOOP_KIND_EXT && snoops[i].stage == SNOOP_STAGE_WAIT_ORDER)
            {
                return true;
            }
            i += 1;
        }
        false
    }

    fn snoop_install_blocked(&self, snoops: &[SnoopSlot; PL2_SNOOP_SLOTS], line_addr: u64) -> bool {
        let mut i = 0;
        while i < PL2_SNOOP_SLOTS {
            if snoops[i].valid
                && snoops[i].line_addr == line_addr
                && !(snoops[i].kind == SNOOP_KIND_EXT && snoops[i].stage == SNOOP_STAGE_WAIT_ORDER)
            {
                return true;
            }
            i += 1;
        }
        false
    }

    /// Reserved-way coordinates of a flat index: bank is
    /// `cluster * NUM_BANKS + bank` and row is the set
    /// within the bank, slicing the index with the sector
    /// mapping so the record names the same physical
    /// bank/row the tag and data RAMs use.
    fn resv_bank_row(&self, index: usize) -> (usize, usize) {
        let bank = pure::cluster_of(index, NUM_CLUSTERS)
            .wrapping_mul(NUM_BANKS)
            .wrapping_add(pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS));
        (bank, pure::set_in_bank_of(index, NUM_CLUSTERS, NUM_BANKS))
    }

    fn resv_index(&self, bank: usize, row: usize) -> usize {
        pure::flat_index(
            bank.wrapping_div(NUM_BANKS),
            bank.wrapping_rem(NUM_BANKS),
            row,
            NUM_CLUSTERS,
            NUM_BANKS,
        )
    }

    /// Victim snapshot of a resident way at reservation
    /// or refresh time (spec 2.3): old key, dirty
    /// generation, location, permission and presence.
    fn victim_snapshot(&self, index: usize, way: usize, idx_bits: u32) -> VictimSnapshot {
        if !self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][way] {
            return VictimSnapshot {
                index,
                way,
                ..VICTIM_SNAPSHOT_EMPTY
            };
        }
        VictimSnapshot {
            valid: true,
            line_addr: pure::line_addr_from(self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][way], index, idx_bits),
            dirty: self.state_dirty[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][way],
            dirty_generation: self.state_dirty_gen[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][way],
            index,
            way,
            permission: pure::coh_state_of(
                self.state_shared[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][way],
                self.state_dirty[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][way],
            ),
            pres_i: self.state_pres_i[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][way],
            pres_d: self.state_pres_d[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][way],
            release_phase: VICTIM_RELEASE_CAPTURED,
        }
    }

    /// The MSHR reference still names the table record:
    /// owner and generation both match (spec 3.3 install
    /// recheck). A revoked or replaced reservation fails.
    fn resv_matches(
        &self,
        resvs: &[[[[[ReservedWay; ASSOC]; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS],
        mshrs: &[MSHREntry<MAX_W>; NUM_MSHRS],
        mk: usize,
    ) -> bool {
        let r = mshrs[mk].resv;
        if !r.valid || r.way >= ASSOC {
            return false;
        }
        let index = self.resv_index(r.bank, r.row);
        if index >= NUM_SETS {
            return false;
        }
        let t = resvs[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][r.way];
        t.valid && t.owner == mk && t.generation == r.generation && t.bank == r.bank
            && t.row == r.row && t.way == r.way
    }

    /// A generation candidate aliases a live reference to
    /// the same way: a stale MSHR reference (revoked, not
    /// yet reacquired or retired) or a victim copyback
    /// record captured under that generation. Acquisition
    /// must drain that reference before reuse at wrap
    /// (spec 3.3); it never issues the aliasing value.
    fn resv_gen_alias(
        &self,
        mshrs: &[MSHREntry<MAX_W>; NUM_MSHRS],
        wbs: &[WbEntry; NUM_WB],
        index: usize,
        way: usize,
        candidate: u8,
        exclude_owner: usize,
    ) -> bool {
        let mut j = 0;
        while j < NUM_MSHRS {
            if j != exclude_owner && mshrs[j].valid && mshrs[j].resv.valid {
                let r = mshrs[j].resv;
                if r.way == way
                    && r.generation == candidate
                    && self.resv_index(r.bank, r.row) == index
                {
                    return true;
                }
            }
            j += 1;
        }
        let mut wi = 0;
        while wi < NUM_WB {
            if wbs[wi].valid
                && wbs[wi].resv_valid
                && wbs[wi].loc_index == index
                && wbs[wi].loc_way == way
                && wbs[wi].resv_generation == candidate
            {
                return true;
            }
            wi += 1;
        }
        false
    }

    /// Next dirty generation for a way: advance by one,
    /// skipping any value a live reference still holds
    /// (a retained-clean copyback snapshot or an MSHR
    /// victim snapshot for this location), so a wrapped
    /// generation never aliases the snapshot it must be
    /// distinguished from (spec 2.3/3.3).
    fn next_dirty_gen(
        &self,
        index: usize,
        way: usize,
        wbs: &[WbEntry],
        mshrs: &[MSHREntry<MAX_W>],
    ) -> u8 {
        let mut cand = self.state_dirty_gen[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][way].wrapping_add(1);
        loop {
            let mut alias = false;
            let mut i = 0;
            while i < wbs.len() {
                if wbs[i].valid
                    && wbs[i].retain
                    && wbs[i].loc_index == index
                    && wbs[i].loc_way == way
                    && wbs[i].dirty_generation == cand
                {
                    alias = true;
                }
                i += 1;
            }
            let mut k = 0;
            while k < mshrs.len() {
                if mshrs[k].valid
                    && mshrs[k].victim.valid
                    && mshrs[k].victim.index == index
                    && mshrs[k].victim.way == way
                    && mshrs[k].victim.dirty_generation == cand
                {
                    alias = true;
                }
                k += 1;
            }
            if !alias {
                return cand;
            }
            cand = cand.wrapping_add(1);
        }
    }

    /// Acquire a reserved way for MSHR `mk` (spec 3.3).
    /// Returns 0 = wait (no eligible way), 1 = acquired
    /// (or already held), 2 = acquired by revoking an
    /// unpromoted prefetch reservation, 3 = held by the
    /// generation wrap drain. With `dry_run` nothing
    /// mutates: issue selection probes reservability and
    /// the issue grant itself acquires before the read
    /// leaves PL2, so a fill that loses memport
    /// arbitration holds no reservation meanwhile.
    /// Victim choice is section 3.3 ranking over
    /// unreserved ways; a resident copy of the new key
    /// reserves its own way. For two selections of the
    /// same way only the winning grant changes the owner:
    /// this is the single grant point, and a reserved way
    /// is never selected again except by revocation.
    fn try_acquire_resv(
        &self,
        resvs: &mut [[[[[ReservedWay; ASSOC]; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS],
        mshrs: &mut [MSHREntry<MAX_W>; NUM_MSHRS],
        wbs: &[WbEntry; NUM_WB],
        mk: usize,
        idx_bits: u32,
        a_lvls: usize,
        dry_run: bool,
        exclude_way: Option<usize>,
        allow_revoke: bool,
    ) -> u8 {
        if self.resv_matches(resvs, mshrs, mk) {
            return 1;
        }
        let index = mshrs[mk].index;
        let tag = mshrs[mk].tag;
        let mut existing: Option<usize> = None;
        let mut w = 0;
        while w < ASSOC {
            if self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] && self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] == tag {
                existing = Some(w);
                break;
            }
            w += 1;
        }
        let demand = allow_revoke && (mshrs[mk].pf_kind == 0 || mshrs[mk].pf_promoted);
        let mut excluded = [false; ASSOC];
        if let Some(ew) = exclude_way {
            if ew < ASSOC {
                excluded[ew] = true;
            }
        }
        let mut revoked = false;
        let mut wrap_blocked = false;
        loop {
            // Candidate way: the resident way, else the
            // best-ranked unreserved, unexcluded way.
            let mut way_opt: Option<usize> = None;
            if let Some(ew) = existing {
                if !excluded[ew] && !resvs[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][ew].valid {
                    way_opt = Some(ew);
                }
            } else {
                let mut blocked = [false; ASSOC];
                let mut bw = 0;
                while bw < ASSOC {
                    blocked[bw] = excluded[bw] || resvs[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][bw].valid;
                    bw += 1;
                }
                way_opt = pure::victim_way(
                    self.state_repl_bits[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)],
                    a_lvls,
                    ASSOC,
                    &self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)],
                    &self.state_dirty[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)],
                    &self.state_pres_i[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)],
                    &self.state_pres_d[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)],
                    &blocked,
                );
            }
            let way = match way_opt {
                Some(way) => way,
                None => {
                    // No eligible way: a demand revokes an
                    // unpromoted prefetch reservation whose
                    // fill has not yet returned (a returned
                    // fill installs first, so revocation
                    // cannot starve it)
                    // (best-ranked such way); the revoked
                    // acquisition keeps its stale reference
                    // and reacquires at install. Otherwise
                    // the fill waits (3.3).
                    if demand && !revoked {
                        let mut blocked = [true; ASSOC];
                        let mut bw = 0;
                        while bw < ASSOC {
                            let t = resvs[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][bw];
                            if t.valid
                                && t.owner < NUM_MSHRS
                                && mshrs[t.owner].valid
                                && mshrs[t.owner].pf_kind != 0
                                && !mshrs[t.owner].pf_promoted
                                && mshrs[t.owner].state != ST_FILL_DONE
                                && mshrs[t.owner].state != ST_PUSH_PENDING
                                && !mshrs[t.owner].protected
                                && !excluded[bw]
                                && (existing.is_none() || existing == Some(bw))
                            {
                                blocked[bw] = false;
                            }
                            bw += 1;
                        }
                        if let Some(rw) = pure::victim_way(
                            self.state_repl_bits[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)],
                            a_lvls,
                            ASSOC,
                            &self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)],
                            &self.state_dirty[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)],
                            &self.state_pres_i[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)],
                            &self.state_pres_d[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)],
                            &blocked,
                        ) {
                            if dry_run {
                                return 2;
                            }
                            resvs[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][rw].valid = false;
                            revoked = true;
                            continue;
                        }
                    }
                    return if wrap_blocked { 3 } else { 0 };
                }
            };
            let candidate = resvs[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][way].generation.wrapping_add(1);
            if self.resv_gen_alias(mshrs, wbs, index, way, candidate, mk) {
                // Wrap drain: another eligible way may
                // still serve; this way waits for the
                // live reference to retire.
                wrap_blocked = true;
                excluded[way] = true;
                if existing.is_some() {
                    return 3;
                }
                continue;
            }
            if dry_run {
                return if revoked { 2 } else { 1 };
            }
            let (bank, row) = self.resv_bank_row(index);
            let rec = ReservedWay {
                valid: true,
                bank,
                row,
                way,
                owner: mk,
                generation: candidate,
            };
            resvs[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][way] = rec;
            mshrs[mk].resv = rec;
            mshrs[mk].victim = self.victim_snapshot(index, way, idx_bits);
            return if revoked { 2 } else { 1 };
        }
    }

    /// Release the reservation at install, fault or
    /// retirement. The table generation retains the last
    /// issued value; the MSHR reference closes.
    fn release_resv(
        &self,
        resvs: &mut [[[[[ReservedWay; ASSOC]; TAG_ROWS]; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS],
        mshrs: &mut [MSHREntry<MAX_W>; NUM_MSHRS],
        mk: usize,
    ) {
        if self.resv_matches(resvs, mshrs, mk) {
            let r = mshrs[mk].resv;
            let index = self.resv_index(r.bank, r.row);
            resvs[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][r.way].valid = false;
        }
        mshrs[mk].resv.valid = false;
    }

    fn free_load_slots(&self) -> usize {
        let mut free = 0usize;
        let mut i = 0;
        while i < N_RD {
            if self.state_held_loads[i].is_none() {
                free = free.wrapping_add(1);
            }
            i += 1;
        }
        free
    }

    fn svc_count(&self, kind: u8) -> usize {
        let mut n = 0usize;
        let mut i = 0;
        while i < 32 {
            if self.state_svc[i].valid && self.state_svc[i].kind == kind {
                n = n.wrapping_add(1);
            }
            i += 1;
        }
        n
    }
    fn perm_join_occupancy(&self) -> usize {
        let mut n = 0usize;
        let mut i = 0;
        while i < PL2_PERM_JOIN_SLOTS {
            if self.state_perm_join[i].is_some() {
                n = n.wrapping_add(1);
            }
            i += 1;
        }
        n
    }
    fn ad_count(&self) -> usize {
        let mut n = 0usize;
        let mut i = 0;
        while i < 2 {
            if self.state_ad[i].valid {
                n = n.wrapping_add(1);
            }
            i += 1;
        }
        n
    }
    fn order_count(&self) -> usize {
        let mut n = 0usize;
        let mut i = 0;
        while i < NUM_ORDER {
            if self.state_order[i].valid {
                n = n.wrapping_add(1);
            }
            i += 1;
        }
        n
    }

    /// A5 freshest-line view at send/response time: overlay every
    /// PL2-local source in serialization order (WB, resident, staged
    /// install, uninstalled fill, staged merge, uninstalled drain
    /// waiters, held store) over `base`. Returns (line, byte cover).
    /// In hardware this is the array read at the send/response grant
    /// plus transient forwarding; the overlay is the model form.
    /// Callers claim the tag row and the sectors they consume
    /// through the grant ledger before capturing
    /// (`sched_fresh_claim`, or the service grant for a
    /// service/A-D capture); resident bytes outside the
    /// consumed sectors and the transient sources are
    /// forwarding, not RAM enables.
    fn fresh_line(
        &self,
        la: u64,
        base: CacheLineBytes,
        base_cover: u64,
        mshrs: &[MSHREntry<MAX_W>],
        wbs: &[WbEntry],
        arr_install: Option<ArrInstallOp>,
        arr_merge: Option<ArrMergeOp>,
        work_store: Option<L1DPL2StoreReq>,
    ) -> (CacheLineBytes, u64) {
        let mut data = base;
        let mut cover = base_cover;
        let index = pure::extract_index(la, NUM_SETS);
        let tg = pure::extract_tag(la, self.index_bits);
        let mut wi = 0;
        while wi < wbs.len() {
            if wbs[wi].valid && wbs[wi].line_addr == la && pure::is_copyback_op(wbs[wi].chi_op) {
                data = wbs[wi].line_data;
                cover = u64::MAX;
                break;
            }
            wi += 1;
        }
        let mut w = 0;
        while w < ASSOC {
            if self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] && self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] == tg {
                data = pure::assemble_sectors(&self.state_data[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::set_in_bank_of(index, NUM_CLUSTERS, NUM_BANKS)][w], PL2_SECTOR_MASK_ALL);
                cover = u64::MAX;
                break;
            }
            w += 1;
        }
        if let Some(inst) = arr_install {
            if inst.index == index && inst.tag == tg {
                data = inst.data;
                cover = u64::MAX;
            }
        }
        // Uninstalled fill (install deferred): authoritative unless a
        // resident/install copy already covers the line.
        if cover != u64::MAX {
            let mut k = 0;
            while k < mshrs.len() {
                let m = &mshrs[k];
                if m.valid && m.line_addr == la && (m.phase == TXN_PHASE_SETTLE || m.phase == TXN_PHASE_REPLAY || (m.phase == TXN_PHASE_SELECT && m.protected)) && m.fault == 0 {
                    data = m.fill_data;
                    cover = u64::MAX;
                    break;
                }
                k += 1;
            }
        }
        if let Some(mg) = arr_merge {
            if mg.index == index {
                let mut w2 = 0;
                while w2 < ASSOC {
                    if w2 == mg.way
                        && self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w2]
                        && self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w2] == tg
                    {
                        data = pure::merge_masked(&data, mg.mask, &mg.data);
                        cover |= mg.mask;
                    }
                    w2 += 1;
                }
            }
        }
        // Accepted drains not yet installed (installed ones are in
        // the resident copy; overlaying them again could revert a
        // younger drain hit).
        let mut k = 0;
        while k < mshrs.len() {
            let m = &mshrs[k];
            if m.valid
                && m.line_addr == la
                && m.access_class == CLS_STORE
                && m.state < ST_PUSH_PENDING
            {
                let mut j = 0;
                while j < m.num_waiters && j < MAX_W {
                    let wt = &m.waiters[j];
                    if !wt.is_load && wt.drain_mask != 0 {
                        data = pure::merge_masked(&data, wt.drain_mask, &wt.line_data);
                        cover |= wt.drain_mask;
                    }
                    j += 1;
                }
            }
            k += 1;
        }
        if let Some(st) = work_store {
            if st.memory_type == MEM_TYPE_CACHEABLE && pure::line_addr_of(st.phys_addr) == la {
                if st.line_mask != 0 {
                    data = pure::merge_masked(&data, st.line_mask, &st.line_data);
                    cover |= st.line_mask;
                } else if st.cbo_type == CBO_ZERO {
                    let off = pure::byte_offset(st.phys_addr);
                    let m = pure::span_mask(off, st.size as usize);
                    data = pure::merge_masked(&data, m, &CACHE_LINE_ZERO);
                    cover |= m;
                } else if st.cbo_type == CBO_NONE && st.size != 0 && st.size <= 8 {
                    let off = pure::byte_offset(st.phys_addr);
                    let m = pure::span_mask(off, st.size as usize);
                    let ld = pure::scalar_to_line_at(st.data, off, st.size as usize);
                    data = pure::merge_masked(&data, m, &ld);
                    cover |= m;
                }
            }
        }
        (data, cover)
    }

    /// Patch staged consumers of `la` with newer bytes (A5): a drain
    /// merge, install, WB completion or A/D write must not leave a
    /// token/push/fill/service capture publishing the older version.
    fn patch_consumers(
        &self,
        la: u64,
        line: &CacheLineBytes,
        mask: u64,
        toks: &mut [RespToken],
        push_q: &mut [PushEntry],
        mshrs: &mut [MSHREntry<MAX_W>],
        svcs: &mut [SvcEntry],
    ) {
        let mut ti = 0;
        while ti < toks.len() {
            let t = &mut toks[ti];
            if t.valid
                && t.kind == TOK_LOAD
                && t.fault == 0
                && pure::line_addr_of(t.phys_addr) == la
            {
                // Stage-aware freshness: before data capture the
                // patch accumulates into the resolve overlay;
                // after capture it patches the captured line
                // (and retires overlay bits it supersedes);
                // after byte select the data/beat patch below
                // is the published form.
                if t.stage == TOK_STAGE_TAG {
                    t.merge_data = pure::merge_masked(&t.merge_data, mask, line);
                    t.merge_mask |= mask;
                } else {
                    t.stage_line = pure::merge_masked(&t.stage_line, mask, line);
                    if t.stage == TOK_STAGE_CAPTURED {
                        t.merge_mask &= !mask;
                    }
                }
                let poff = pure::byte_offset(t.phys_addr);
                let mut i = 0usize;
                while i < t.size as usize && i < 8 && poff.wrapping_add(i) < CACHE_BLK_SIZE {
                    let bo = poff.wrapping_add(i);
                    if (mask.wrapping_shr(bo as u32) & 1) != 0 {
                        let sh = i.wrapping_mul(8) as u32;
                        t.data = (t.data & !(0xFFu64.wrapping_shl(sh)))
                            | ((line[bo] as u64).wrapping_shl(sh));
                    }
                    i += 1;
                }
                if t.use_bank_map {
                    let mut n = 0usize;
                    while n < 16 {
                        if t.bank_map[n].present {
                            let bo = n.wrapping_add(
                                16usize.wrapping_mul(t.bank_map[n].bankaddr as usize),
                            );
                            if bo < CACHE_BLK_SIZE && (mask.wrapping_shr(bo as u32) & 1) != 0 {
                                t.beat_data[n] = line[bo];
                            }
                        }
                        n += 1;
                    }
                }
            }
            ti += 1;
        }
        let mut pk = 0;
        while pk < push_q.len() {
            if push_q[pk].valid && push_q[pk].line_addr == la {
                push_q[pk].line_data = pure::merge_masked(&push_q[pk].line_data, mask, line);
            }
            pk += 1;
        }
        let mut k = 0;
        while k < mshrs.len() {
            if mshrs[k].valid && mshrs[k].line_addr == la && mshrs[k].state >= ST_FILL_DONE {
                mshrs[k].fill_data = pure::merge_masked(&mshrs[k].fill_data, mask, line);
            }
            k += 1;
        }
        let mut si = 0;
        while si < svcs.len() {
            if svcs[si].valid && svcs[si].done && pure::line_addr_of(svcs[si].paddr) == la {
                svcs[si].data = pure::merge_masked(&svcs[si].data, mask, line);
            }
            si += 1;
        }
    }

    /// Insert a token slot into its channel return queue,
    /// ordered by `(ready_cycle, seq)` (spec 4.2 age order,
    /// allocation-sequence tie-break; F12 rotating cursor
    /// allocation makes slot order meaningless for equals).
    /// In hardware this is the parallel age compare plus
    /// shift mux at token creation, off the route path.
    fn ret_insert(&self, list: &mut [Option<usize>], toks: &[RespToken], slot: usize) {
        let ready = toks[slot].ready_cycle;
        let mut pos = list.len();
        let mut i = 0;
        while i < list.len() {
            match list[i] {
                None => {
                    pos = i;
                    break;
                }
                Some(other) => {
                    if toks[other].ready_cycle > ready
                        || (toks[other].ready_cycle == ready && toks[other].seq > toks[slot].seq)
                    {
                        pos = i;
                        break;
                    }
                }
            }
            i += 1;
        }
        if pos < list.len() {
            let mut j = list.len() - 1;
            while j > pos {
                list[j] = list[j - 1];
                j -= 1;
            }
            list[pos] = Some(slot);
        }
    }

    /// Remove the queue entry at `pos`, shifting younger
    /// entries toward the head (route-stage mux).
    fn ret_remove(&self, list: &mut [Option<usize>], pos: usize) {
        let mut j = pos;
        while j + 1 < list.len() {
            list[j] = list[j + 1];
            j += 1;
        }
        if !list.is_empty() {
            let last = list.len() - 1;
            list[last] = None;
        }
    }

    /// Tag-subbank grant check (spec 2.2): the RAM is free, or
    /// already granted to the same line (coalesced operation)
    /// with no second writer.
    fn sched_tag_peek(&self, led: &SchedLedgerFor<NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS, ASSOC>, index: usize, line: u64, write: bool) -> bool {
        let cl = pure::cluster_of(index, NUM_CLUSTERS);
        let bk = pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS);
        let sub = pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS);
        !led.tag_valid[cl][bk][sub]
            || (!led.tag_exclusive[cl][bk][sub]
                && led.tag_line[cl][bk][sub] == line
                && !(write && led.tag_write[cl][bk][sub]))
    }

    /// Whether the tag subbank of `index` is already
    /// granted this cycle (any line).
    fn sched_tag_claimed(&self, led: &SchedLedgerFor<NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS, ASSOC>, index: usize) -> bool {
        let cl = pure::cluster_of(index, NUM_CLUSTERS);
        let bk = pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS);
        let sub = pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS);
        led.tag_valid[cl][bk][sub]
    }

    /// Claim the predictor RAM of `index`'s subbank for a
    /// read riding a speculative grant (spec 3.2).
    fn sched_pred_claim(&self, led: &mut SchedLedgerFor<NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS, ASSOC>, index: usize) {
        let cl = pure::cluster_of(index, NUM_CLUSTERS);
        let bk = pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS);
        let sub = pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS);
        led.pred_claimed[cl][bk][sub] = true;
    }

    /// Claim the predictor RAM of `index`'s subbank for a
    /// rank-5 training update; false when a read or an
    /// earlier update already claimed it.
    fn sched_pred_try_claim(&self, led: &mut SchedLedgerFor<NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS, ASSOC>, index: usize) -> bool {
        let cl = pure::cluster_of(index, NUM_CLUSTERS);
        let bk = pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS);
        let sub = pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS);
        if led.pred_claimed[cl][bk][sub] {
            return false;
        }
        led.pred_claimed[cl][bk][sub] = true;
        true
    }

    /// Claim the tag-subbank grant; a loss is counted and the
    /// caller retries the operation next cycle.
    fn sched_tag_claim(
        &self,
        led: &mut SchedLedgerFor<NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS, ASSOC>,
        index: usize,
        line: u64,
        write: bool,
    ) -> bool {
        if !self.sched_tag_peek(led, index, line, write) {
            led.tag_conflicts = led.tag_conflicts.wrapping_add(1);
            return false;
        }
        let cl = pure::cluster_of(index, NUM_CLUSTERS);
        let bk = pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS);
        let sub = pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS);
        led.tag_valid[cl][bk][sub] = true;
        led.tag_line[cl][bk][sub] = line;
        led.tag_write[cl][bk][sub] = led.tag_write[cl][bk][sub] || write;
        true
    }

    /// Bank data grant check by way and sector (spec 2.2):
    /// every named sector RAM is free or already granted to
    /// the same line with no second writer.
    fn sched_data_peek(
        &self,
        led: &SchedLedgerFor<NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS, ASSOC>,
        index: usize,
        way: usize,
        sectors: usize,
        line: u64,
        write: bool,
    ) -> bool {
        let cl = pure::cluster_of(index, NUM_CLUSTERS);
        let bk = pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS);
        let wy = if way < ASSOC { way } else { ASSOC - 1 };
        let mut sec = 0usize;
        while sec < 4 {
            if sectors.wrapping_shr(sec as u32) & 1 != 0
                && led.data_valid[cl][bk][wy][sec]
                && (led.data_line[cl][bk][wy][sec] != line
                    || (write && led.data_write[cl][bk][wy][sec]))
            {
                return false;
            }
            sec += 1;
        }
        true
    }

    /// Claim the bank data grant for `sectors` of `way`.
    fn sched_data_claim(
        &self,
        led: &mut SchedLedgerFor<NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS, ASSOC>,
        index: usize,
        way: usize,
        sectors: usize,
        line: u64,
        write: bool,
    ) -> bool {
        if !self.sched_data_peek(led, index, way, sectors, line, write) {
            led.data_conflicts = led.data_conflicts.wrapping_add(1);
            return false;
        }
        let cl = pure::cluster_of(index, NUM_CLUSTERS);
        let bk = pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS);
        let wy = if way < ASSOC { way } else { ASSOC - 1 };
        let mut sec = 0usize;
        while sec < 4 {
            if sectors.wrapping_shr(sec as u32) & 1 != 0 {
                led.data_valid[cl][bk][wy][sec] = true;
                led.data_line[cl][bk][wy][sec] = line;
                led.data_write[cl][bk][wy][sec] =
                    led.data_write[cl][bk][wy][sec] || write;
            }
            sec += 1;
        }
        true
    }

    /// Exclusive tag-subbank claim (spec 2.2): the RAM is
    /// free and no same-line operation may coalesce into
    /// it. Used by the warm-shutdown scan, whose empty-set
    /// step names no line. A loss is counted and the scan
    /// retries the same set next cycle.
    fn sched_tag_claim_exclusive(&self, led: &mut SchedLedgerFor<NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS, ASSOC>, index: usize) -> bool {
        let cl = pure::cluster_of(index, NUM_CLUSTERS);
        let bk = pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS);
        let sub = pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS);
        if led.tag_valid[cl][bk][sub] {
            led.tag_conflicts = led.tag_conflicts.wrapping_add(1);
            return false;
        }
        led.tag_valid[cl][bk][sub] = true;
        led.tag_write[cl][bk][sub] = true;
        led.tag_exclusive[cl][bk][sub] = true;
        true
    }

    /// Service-port grant check (spec 2.2/7.2): the cluster
    /// admits `PL2_SERVICE_PORTS_PER_CLUSTER` service
    /// operations per cycle and a write needs the
    /// write-capable subset. Every service class -- drain,
    /// maintenance, confirmed retry (keep), instruction,
    /// MMU, A/D, prefetch -- gates on this, not only the
    /// service-queue classes.
    fn sched_svc_peek(&self, led: &SchedLedgerFor<NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS, ASSOC>, cluster: usize, write: bool) -> bool {
        led.svc_ports[cluster] < PL2_SERVICE_PORTS_PER_CLUSTER
            && (!write || led.svc_write_ports[cluster] < PL2_WRITE_PORTS_PER_CLUSTER)
    }

    /// Claim one service port of `cluster`; a loss is
    /// counted as a service deferral and the caller holds
    /// the operation for the next cycle (exactly once).
    fn sched_svc_claim(&self, led: &mut SchedLedgerFor<NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS, ASSOC>, cluster: usize, write: bool) -> bool {
        if !self.sched_svc_peek(led, cluster, write) {
            led.svc_deferrals = led.svc_deferrals.wrapping_add(1);
            return false;
        }
        led.svc_ports[cluster] = led.svc_ports[cluster].wrapping_add(1);
        if write {
            led.svc_write_ports[cluster] = led.svc_write_ports[cluster].wrapping_add(1);
        }
        true
    }

    /// Fresh-line array grant (spec 2.2): a fresh-at-send /
    /// fresh-at-response capture reads the tag row and the
    /// consumed sectors of the resident way, so it claims
    /// exactly those RAMs through the same ledger as
    /// demand/service/install. Both grants are peeked
    /// before either is claimed, so a loss claims nothing
    /// and the caller retains the entry and retries next
    /// cycle. Transient overlay sources (fill buffer,
    /// staged merge, held drain) are forwarding, not RAM
    /// reads, and claim nothing; sectors the caller does
    /// not consume are not claimed.
    fn sched_fresh_claim(&self, led: &mut SchedLedgerFor<NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS, ASSOC>, la: u64, sectors: usize) -> bool {
        let index = pure::extract_index(la, NUM_SETS);
        let tg = pure::extract_tag(la, self.index_bits);
        let way = self.sched_resident_way(index, tg);
        let tag_ok = self.sched_tag_peek(led, index, la, false);
        let data_ok = match way {
            Some(wy) => self.sched_data_peek(led, index, wy, sectors, la, false),
            None => true,
        };
        if !(tag_ok && data_ok) {
            led.tag_conflicts = led.tag_conflicts.wrapping_add(1);
            return false;
        }
        let _ = self.sched_tag_claim(led, index, la, false);
        if let Some(wy) = way {
            let _ = self.sched_data_claim(led, index, wy, sectors, la, false);
        }
        true
    }

    /// Resident way of a line in the committed arrays, if any.
    fn sched_resident_way(&self, index: usize, tag: u64) -> Option<usize> {
        let mut w = 0;
        while w < ASSOC {
            if self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] && self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] == tag {
                return Some(w);
            }
            w += 1;
        }
        None
    }

    /// Advance due hit-pipeline stages (spec 4.1 C5-C6):
    /// TAG captures the resident line by registered way and
    /// resolves the transient/store overlay; CAPTURED (rare
    /// bypass) resolves only; RESOLVED selects scalar/beat
    /// bytes into the return register. With `force_ready`, a
    /// token whose ready edge arrived inside the stage window
    /// (short-LAT keep) advances every remaining stage now,
    /// so route timing never slips.
    fn hit_stage_advance(
        &self,
        toks: &mut [RespToken],
        push_q: &mut [PushEntry],
        led: &mut SchedLedgerFor<NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS, ASSOC>,
        cyc: u64,
        force_ready: bool,
        sector_rd_en: &mut [u64; PL2_NUM_SECTORS],
    ) {
        // Age order (ready edge, allocation sequence) decides
        // contested bank data grants (spec 2.2/4.2); same-line
        // captures coalesce into the one sector read.
        let mut done_scan = [false; 64];
        let mut scanned = 0usize;
        while scanned < toks.len() && scanned < 64 {
            let mut ti_opt: Option<usize> = None;
            let mut ci = 0usize;
            while ci < toks.len() && ci < 64 {
                if !done_scan[ci] && toks[ci].valid && toks[ci].kind == TOK_LOAD {
                    let better = match ti_opt {
                        None => true,
                        Some(b) => {
                            toks[ci].ready_cycle < toks[b].ready_cycle
                                || (toks[ci].ready_cycle == toks[b].ready_cycle
                                    && toks[ci].seq < toks[b].seq)
                        }
                    };
                    if better {
                        ti_opt = Some(ci);
                    }
                }
                ci += 1;
            }
            let ti = match ti_opt {
                Some(v) => v,
                None => break,
            };
            done_scan[ti] = true;
            scanned += 1;
            while toks[ti].valid
                && toks[ti].kind == TOK_LOAD
                && toks[ti].stage != TOK_STAGE_DONE
                && (toks[ti].stage_due <= cyc || (force_ready && toks[ti].ready_cycle <= cyc))
            {
                let t = toks[ti];
                if t.stage == TOK_STAGE_TAG {
                    // Bank data grant by way and sector (spec
                    // 2.2): the selected sectors, or the whole
                    // line when a refill push rides the hit. A
                    // loss defers the data stage one cycle; the
                    // L2_LAT slack absorbs it before the ready
                    // edge, and only a sustained conflict past
                    // the ready edge slips the return.
                    let la0 = pure::line_addr_of(t.phys_addr);
                    let sectors = if t.push_slot.is_some() {
                        0xFusize
                    } else if t.use_bank_map {
                        pure::sched_beat_sectors(&t.bank_map)
                    } else {
                        pure::sched_span_sectors(
                            pure::byte_offset(t.phys_addr),
                            t.size as usize,
                        )
                    };
                    if sectors != 0
                        && !self.sched_data_claim(
                            led, t.hit_index, t.hit_way, sectors, la0, false,
                        )
                    {
                        toks[ti].stage_due = cyc.wrapping_add(1);
                        break;
                    }
                }
                if t.stage == TOK_STAGE_TAG || t.stage == TOK_STAGE_CAPTURED {
                    let la = pure::line_addr_of(t.phys_addr);
                    let mut line = t.stage_line;
                    if t.stage == TOK_STAGE_TAG
                        && t.hit_way < ASSOC
                        && self.state_valid[pure::cluster_of(t.hit_index, NUM_CLUSTERS)][pure::bank_of(t.hit_index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(t.hit_index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(t.hit_index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][t.hit_way]
                        && self.state_tag[pure::cluster_of(t.hit_index, NUM_CLUSTERS)][pure::bank_of(t.hit_index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(t.hit_index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(t.hit_index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][t.hit_way]
                            == pure::extract_tag(la, self.index_bits)
                    {
                        // Sector enables (spec 2.1): a refill
                        // push is a full-line read (every
                        // sector); otherwise only the sectors
                        // the scalar/mapped access selects.
                        let sector_mask = if t.push_slot.is_some() {
                            PL2_SECTOR_MASK_ALL
                        } else {
                            pure::sector_mask_of_load(
                                pure::byte_offset(t.phys_addr),
                                t.size as usize,
                                t.use_bank_map,
                                &t.bank_map,
                            )
                        };
                        let mut se = 0usize;
                        while se < PL2_NUM_SECTORS {
                            if (sector_mask.wrapping_shr(se as u32) & 1) != 0 {
                                sector_rd_en[se] = sector_rd_en[se].wrapping_add(1);
                            }
                            se += 1;
                        }
                        line = pure::assemble_sectors(
                            &self.state_data[pure::cluster_of(t.hit_index, NUM_CLUSTERS)][pure::bank_of(t.hit_index, NUM_CLUSTERS, NUM_BANKS)][pure::set_in_bank_of(t.hit_index, NUM_CLUSTERS, NUM_BANKS)][t.hit_way],
                            sector_mask,
                        );
                    }
                    line = pure::merge_masked(&line, t.merge_mask, &t.merge_data);
                    toks[ti].stage_line = line;
                    if let Some(ps) = t.push_slot {
                        if ps < push_q.len()
                            && push_q[ps].valid
                            && !push_q[ps].data_ready
                            && push_q[ps].line_addr == la
                        {
                            push_q[ps].line_data = line;
                            push_q[ps].upd_cycle = cyc;
                            push_q[ps].data_ready = true;
                        }
                    }
                    toks[ti].stage = TOK_STAGE_RESOLVED;
                    toks[ti].stage_due = cyc.wrapping_add(1);
                } else {
                    toks[ti].data = pure::extract_bytes(
                        &t.stage_line,
                        pure::byte_offset(t.phys_addr),
                        t.size as usize,
                    );
                    toks[ti].beat_data = if t.use_bank_map {
                        pure::extract_beat_bytes(&t.stage_line, &t.bank_map)
                    } else {
                        DCACHE_BEAT_ZERO
                    };
                    toks[ti].stage = TOK_STAGE_DONE;
                }
            }
        }
    }

    fn pf_fb_enqueue(&self, fb: &mut [PfFbEntry; 8], is_ipf: bool, source_id: usize, event: u8) {
        // §1.4: a full feedback queue can lose a sample; it cannot
        // delay demand traffic.
        let mut i = 0;
        while i < 8 {
            if !fb[i].valid {
                fb[i] = PfFbEntry {
                    valid: true,
                    is_ipf,
                    source_id,
                    event,
                };
                return;
            }
            i += 1;
        }
    }

    fn ep_claim(&self, eps: &mut [EpEntry; 8], key: u64) -> bool {
        let mut i = 0;
        while i < 8 {
            if eps[i].valid && eps[i].key == key {
                return true;
            }
            i += 1;
        }
        let mut j = 0;
        while j < 8 {
            if !eps[j].valid {
                eps[j] = EpEntry { valid: true, key };
                return true;
            }
            j += 1;
        }
        false
    }

    /// Acceptance classification of one NC span against the
    /// platform endpoint map (§§6.1/6.2), returning
    /// `(endpoint_key, chi_order, home_node, home_valid,
    /// max_width, fault)`. The PL2 NC intake carries no
    /// hart identity (private L2, one ordering source), so
    /// classification uses the demand CHI space and hart 0;
    /// the key still folds the ordering source in, so a
    /// future multi-source intake only changes the hart
    /// argument. An unmapped span keeps the fallback seam
    /// key/order (space-folded) with no home and
    /// no width cap. A mapped span takes the range domain,
    /// home and cap. An unsupported target/shape faults:
    /// the caller completes the slot with an error before
    /// any issue, the existing unsupported-NC form (slot
    /// consumed, exactly one fault response). On the legacy
    /// port there is no partition form, so a mapped span
    /// wider than the endpoint cap faults there instead of
    /// issuing one over-wide transfer; a scattered beat
    /// sequences exact bytes and is exempt. The wire path
    /// partitions a normal-NC span at the cap.
    fn classify_nc(
        &self,
        pa: u64,
        span_size: usize,
        memory_type: u8,
        excl: bool,
        seq_beat: bool,
    ) -> (u64, u8, u16, bool, u8, bool) {
        // `pa` arrives in internal key form; the map is
        // keyed by (space, clean PA) and the fallback
        // endpoint record stays distinct per space (bit 62,
        // below the mapped-domain tag bit 63).
        let space = pure::key_space(pa);
        let pa = pure::key_pa(pa);
        let fallback_key =
            pure::endpoint_key(pa, memory_type) | ((space as u64) << 62);
        let fallback_order = pure::chi_order_of(memory_type);
        if span_size == 0 {
            return (fallback_key, fallback_order, 0, false, 0, false);
        }
        let partitionable = memory_type == MT_NORMAL_NC && !excl;
        match pure::EndpointMap::<16>::lookup_span(
            &self.state_endpoint_map,
            space,
            pa,
            span_size,
            memory_type,
            excl,
            0,
            partitionable,
        ) {
            Ok(hit) => match hit.home_node {
                Some(home) => {
                    let over_wide_legacy =
                        !self.chi_demand_wire && !seq_beat && span_size > hit.max_width as usize;
                    (
                        hit.endpoint_key,
                        hit.chi_order,
                        home,
                        true,
                        hit.max_width,
                        over_wide_legacy,
                    )
                }
                None => (fallback_key, fallback_order, 0, false, 0, false),
            },
            Err(_) => (fallback_key, fallback_order, 0, false, 0, true),
        }
    }

    fn line_to_bits(&self, line: &CacheLineBytes) -> Bits<512> {
        let mut out = Bits::<512>::ZERO;
        let mut w = 0usize;
        while w < 8 {
            let v = pure::extract_bytes(line, w.wrapping_mul(8), 8);
            out = out | (Bits::<512>::from_u64(v) << (w.wrapping_mul(64)));
            w += 1;
        }
        out
    }

    #[callee(rdy = self.pending_load_reqs.len() < self.free_load_slots() && self.state_ws_phase == WS_IDLE, vis = bypass)]
    pub fn l1d_pl2_load_req(&mut self, mut req: L1DPL2LoadReq) {
        assert!(req.space <= 1, "PL2: CHI space above NS width");
        req.phys_addr = pure::key_addr(req.space, req.phys_addr);
        self.pending_load_reqs.push(req);
    }

    #[callee(rdy = !self.pending_store_req.valid() && self.state_held_store.is_none() && self.state_ws_phase != WS_DONE, vis = bypass)]
    pub fn l1d_pl2_store_req(&mut self, mut req: L1DPL2StoreReq) {
        assert!(req.space <= 1, "PL2: CHI space above NS width");
        req.phys_addr = pure::key_addr(req.space, req.phys_addr);
        self.pending_store_req.set(req);
    }

    #[callee(rdy = !self.pending_ctrl_cmd.valid() && self.state_held_ctrl.is_none() && self.state_ws_phase == WS_IDLE, vis = bypass)]
    pub fn cache_ctrl_cmd(&mut self, mut cmd: CacheCtrlCmd) {
        assert!(cmd.space <= 1, "PL2: CHI space above NS width");
        cmd.line_addr = pure::key_addr(cmd.space, cmd.line_addr);
        self.pending_ctrl_cmd.set(cmd);
    }

    #[callee(rdy = !self.pending_mem_resp.valid(), vis = bypass)]
    pub fn pl2_mem_resp(&mut self, resp: PL2MemResp) {
        self.pending_mem_resp.set(resp);
    }

    /// CHI demand completion from the RN-F adapter: exactly
    /// one per presented `chi_txn_req`, echoing `owner_id`.
    /// A completion matching no live issued slot (duplicate,
    /// stale, unsolicited) is ignored and changes no state,
    /// so fill installation is exactly-once by mem-id.
    #[callee(rdy = !self.pending_chi_done.valid(), vis = bypass)]
    pub fn chi_txn_done(&mut self, done: WireTxnDone) {
        self.pending_chi_done.set(done);
    }

    /// Critical-data bypass beat from the RN-F adapter
    /// (spec 3.4): a partial fill whose permission and
    /// error verdict are final. `state` is the final
    /// permission (PassDirty folded). At most one per
    /// demand transaction, ahead of its `chi_txn_done`;
    /// an event matching no live issued load entry
    /// (stale, duplicate, already settled) is ignored.
    #[callee(rdy = !self.pending_chi_crit.valid(), vis = bypass)]
    pub fn chi_crit_beat(&mut self, crit: WireCritBeat) {
        self.pending_chi_crit.set(crit);
    }

    #[callee(rdy = !self.pending_ic_req.valid() && self.svc_count(SVC_IC) < 4 && self.state_ws_phase == WS_IDLE, vis = bypass)]
    pub fn ic_mem_req(&mut self, mut req: ICacheMemReq) {
        assert!(req.space <= 1, "PL2: CHI space above NS width");
        req.paddr = pure::key_addr(req.space, req.paddr);
        self.pending_ic_req.set(req);
    }

    #[callee(rdy = !self.pending_mmu_req.valid() && self.svc_count(SVC_MMU_RD) < 4 && self.state_ws_phase == WS_IDLE, vis = bypass)]
    pub fn mmu_pl2_req(&mut self, mut req: MMUPL2Req) {
        assert!(req.space <= 1, "PL2: CHI space above NS width");
        req.paddr = pure::key_addr(req.space, req.paddr);
        self.pending_mmu_req.set(req);
    }

    #[callee(rdy = !self.pending_ad_write.valid() && self.ad_count() < 2 && self.state_ws_phase == WS_IDLE, vis = bypass)]
    pub fn mmu_pl2_ad_write(&mut self, mut req: MMUADWrite) {
        assert!(req.space <= 1, "PL2: CHI space above NS width");
        req.paddr = pure::key_addr(req.space, req.paddr);
        self.pending_ad_write.set(req);
    }

    #[callee(rdy = !self.pending_ipf_req.valid() && self.svc_count(SVC_IPF) < 8 && self.state_ws_phase == WS_IDLE, vis = bypass)]
    pub fn ipf_req(&mut self, mut req: PrefetchReq) {
        assert!(req.space <= 1, "PL2: CHI space above NS width");
        req.line_addr = pure::key_addr(req.space, req.line_addr);
        self.pending_ipf_req.set(req);
    }

    #[callee(rdy = !self.pending_dpf_req.valid() && self.svc_count(SVC_DPF) < 16 && self.state_ws_phase == WS_IDLE, vis = bypass)]
    pub fn dpf_req(&mut self, mut req: PrefetchReq) {
        assert!(req.space <= 1, "PL2: CHI space above NS width");
        req.line_addr = pure::key_addr(req.space, req.line_addr);
        self.pending_dpf_req.set(req);
    }

    /// Order-cut intake (§6.3): ready only while the intake
    /// register is empty and a table slot is free, so an
    /// accepted cut always has a guaranteed slot (the pending
    /// register is the only other producer and completion only
    /// frees slots). A duplicate live `(tid, id)` cannot be
    /// refused here -- ready is state-only and cannot see the
    /// request identity -- so it is accepted into the intake
    /// register and held there (ready low) until the original
    /// completes; it never becomes a second live entry and is
    /// never silently dropped.
    #[callee(rdy = !self.pending_order_req.valid() && self.order_count() < NUM_ORDER && self.state_ws_phase == WS_IDLE, vis = bypass)]
    pub fn order_req(&mut self, req: OrderReq) {
        self.pending_order_req.set(req);
    }

    /// External snoop intake (spec 5.3): link capacity is
    /// granted only for an available snoop slot; no ordinary
    /// miss resource is the sole path for a snoop response.
    #[callee(rdy = !self.pending_ext_snoop.valid() && self.snoop_free_slots() > 0, vis = bypass)]
    pub fn ext_snoop_req(&mut self, mut req: ExtSnoopReq) {
        assert!(req.space <= 1, "PL2: CHI space above NS width");
        req.line_addr = pure::key_addr(req.space, req.line_addr);
        self.pending_ext_snoop.set(req);
    }

    /// L1DCache snoop acknowledgment (L1DCache spec 1.18).
    #[callee(rdy = !self.pending_snoop_ack.valid(), vis = bypass)]
    pub fn snoop_inv_ack(&mut self, ack: SnoopInvAck) {
        self.pending_snoop_ack.set(ack);
    }

    /// ICache back-invalidation acknowledgment (spec 1.2).
    #[callee(rdy = !self.pending_ic_ack.valid(), vis = bypass)]
    pub fn ic_inv_ack(&mut self, ack: IcInvAck) {
        self.pending_ic_ack.set(ack);
    }

    /// LSQ release-event acceptance through CacheCtrl (5.4).
    #[callee(rdy = !self.pending_release_ack.valid(), vis = bypass)]
    pub fn release_ack(&mut self, ack: ReleaseAck) {
        self.pending_release_ack.set(ack);
    }

    /// DVM snoop part intake (spec 5.3): granted for a live
    /// slot with the same identity or a free slot.
    #[callee(rdy = self.pending_ext_dvm.len() < 4, vis = bypass)]
    pub fn ext_dvm_req(&mut self, req: ExtDvmReq) {
        self.pending_ext_dvm.push(req);
    }

    /// TLBI barrier completion (MMU spec 3.6 `tlbi_complete`);
    /// shared with local barriers, unmatched reports ignored.
    #[callee(rdy = !self.pending_dvm_tlbi_complete.valid(), vis = bypass)]
    pub fn dvm_tlbi_complete(&mut self, tid: usize) {
        self.pending_dvm_tlbi_complete.set(tid);
    }

    /// ICache flush completion; shared with local flushes,
    /// unmatched reports ignored.
    #[callee(rdy = !self.pending_dvm_ic_ack.valid(), vis = bypass)]
    pub fn dvm_ic_flush_ack(&mut self, ack: ICacheFlushAck) {
        self.pending_dvm_ic_ack.set(ack);
    }

    /// CleanUnique grant from the CHI adapter seam: exactly
    /// one per presented `perm_upgrade_req`, echoing its
    /// `line_addr`/`upgrade_id` (see `PermUpgradeReq`).
    #[callee(rdy = !self.pending_perm_grant.valid(), vis = bypass)]
    pub fn perm_upgrade_grant(&mut self, mut grant: PermUpgradeGrant) {
        assert!(grant.space <= 1, "PL2: CHI space above NS width");
        grant.line_addr = pure::key_addr(grant.space, grant.line_addr);
        self.pending_perm_grant.set(grant);
    }

    /// Returned-state report from the CHI adapter seam.
    /// Backpressured while the absent-line join buffer is
    /// full: the producer holds the report until a joined
    /// entry applies or is superseded, never a silent drop
    /// (see `PermUpdate`).
    #[callee(rdy = !self.pending_perm_update.valid() && self.perm_join_occupancy() < PL2_PERM_JOIN_SLOTS, vis = bypass)]
    pub fn perm_update_req(&mut self, mut upd: PermUpdate) {
        assert!(upd.space <= 1, "PL2: CHI space above NS width");
        upd.line_addr = pure::key_addr(upd.space, upd.line_addr);
        self.pending_perm_update.set(upd);
    }

    /// Platform endpoint-map configure (§§1.5/6.1): install
    /// one endpoint range. Accepted into the cycle batch;
    /// `up_process` installs it only while no NC slot,
    /// endpoint record or NC intake is live, else refuses
    /// counted with the map unchanged. The composed CPU
    /// drives this from `SnoopPortCL::endpoint_cfg_in`.
    #[callee(rdy = !self.pending_endpoint_cfg.valid(), vis = bypass)]
    pub fn endpoint_cfg_in(&mut self, range: EndpointRange) {
        self.pending_endpoint_cfg.set(range);
    }

    /// Spec 1.1 `pl2_lookup` C1 offer; returns the fixed capture
    /// bit. Capture depends on local capacity only: a free
    /// per-lane slot (a same-edge C3 resolution frees its slot
    /// for this offer) plus reserved confirmed-service capacity.
    /// An uncached or ineligible offer is never captured (3.1);
    /// refusal creates no obligation.
    #[callee(rdy = self.pending_spec_offer.len() < N_RD, vis = bypass)]
    pub fn pl2_lookup(&mut self, mut offer: Pl2LookupOffer) -> bool {
        assert!(offer.space <= 1, "PL2: CHI space above NS width");
        offer.phys_addr = pure::key_addr(offer.space, offer.phys_addr);
        if self.state_ws_phase != WS_IDLE
            || offer.lane >= N_RD
            || offer.memory_type != MEM_TYPE_CACHEABLE
        {
            return false;
        }
        let mut lane_occ = 0usize;
        let mut total_occ = 0usize;
        let mut l = 0;
        while l < N_RD {
            let mut d = 0;
            while d < PL2_SPEC_CAP_DEPTH {
                if self.state_spec_cap[l][d].valid {
                    total_occ += 1;
                    if l == offer.lane {
                        lane_occ += 1;
                    }
                }
                d += 1;
            }
            l += 1;
        }
        let mut k = 0;
        while k < PL2_KEEP_DEPTH {
            if self.state_keeps[k].valid {
                total_occ += 1;
            }
            k += 1;
        }
        let mut lane_pending = 0usize;
        for o in self.pending_spec_offer.as_slice() {
            if o.lane == offer.lane {
                lane_pending += 1;
            }
        }
        let mut lane_freeing = 0usize;
        for r in self.pending_spec_resolve.as_slice() {
            if r.lane == offer.lane {
                lane_freeing += 1;
            }
        }
        let lane_live = lane_occ + lane_pending;
        let lane_live = if lane_live > lane_freeing {
            lane_live - lane_freeing
        } else {
            0
        };
        if lane_live >= PL2_SPEC_CAP_DEPTH {
            return false;
        }
        if total_occ + self.pending_spec_offer.len() >= PL2_KEEP_DEPTH {
            return false;
        }
        self.pending_spec_offer.push(offer);
        true
    }

    /// Spec 1.1 `pl2_resolve` C3 fixed slot per capture. Always
    /// accepted into the cycle batch; a resolution naming no live
    /// capture is dropped by identity check in `up_process`.
    #[callee(rdy = self.pending_spec_resolve.len() < N_RD, vis = bypass)]
    pub fn pl2_resolve(&mut self, mut resolve: Pl2Resolve) {
        assert!(resolve.space <= 1, "PL2: CHI space above NS width");
        resolve.phys_addr = pure::key_addr(resolve.space, resolve.phys_addr);
        self.pending_spec_resolve.push(resolve);
    }

    /// Warm-shutdown request (spec 6.4): starts the
    /// sequencer only from `WS_IDLE`; a duplicate while
    /// draining/scanning/done is refused counted in
    /// `up_process`, never a second sequence (and never a
    /// held offer that fires after resume). The gate is
    /// state-free so the composed SnoopPort handshake has
    /// no combinational cycle through the sequencer phase.
    #[callee(rdy = !self.pending_ws_req.valid(), vis = bypass)]
    pub fn warm_shutdown_req(&mut self, _req: ()) {
        self.pending_ws_req.set(true);
    }

    /// Link re-activation resume (spec 6.4): `WS_DONE` with
    /// the done emission delivered returns to `WS_IDLE` and
    /// offers resume; in `WS_IDLE` it is an idempotent
    /// no-op (initial activation); during drain/scan it is
    /// refused counted -- shutdown has no cancel. While the
    /// done emission is held the resume stays in pending,
    /// so it cannot overtake the exactly-once done. The
    /// gate is state-free (see `warm_shutdown_req`).
    #[callee(rdy = !self.pending_ws_resume.valid(), vis = bypass)]
    pub fn warm_shutdown_resume(&mut self, _req: ()) {
        self.pending_ws_resume.set(true);
    }

    /// Unified 5-phase tick: Intake -> Fill -> Memport -> Push -> Resp.
    #[once]
    pub fn up_process(&mut self) {
        let idx_bits = self.index_bits;
        let a_lvls = self.assoc_levels;
        let id_mask = self.mem_id_mask;
        let wb_prio_thr = self.wb_prio_threshold;
        let cyc = self.state_cycle;
        let l2_lat_u64 = L2_LAT as u64;

        // Warm-shutdown sequencer state (spec 6.4). A request
        // accepted this cycle stops offers from the next
        // cycle's ready gates; offers already accepted into
        // pending/held storage are drain work below.
        let mut ws_phase = self.state_ws_phase;
        let mut ws_set = self.state_ws_set;
        let mut ws_pass_found = self.state_ws_pass_found;
        let mut ws_activity = self.state_ws_activity;
        let mut ws_done_pending = self.state_ws_done_pending;
        let mut ws_req_count = self.state_ws_req_count;
        let mut ws_done_count = self.state_ws_done_count;
        let mut ws_resume_count = self.state_ws_resume_count;
        let mut ws_refused_count = self.state_ws_refused_count;
        let mut ws_clean_count = self.state_ws_clean_count;
        let mut ws_withdraw_count = self.state_ws_withdraw_count;
        let mut ws_invalidate_count = self.state_ws_invalidate_count;
        let mut ws_pass_count = self.state_ws_pass_count;
        if self.pending_ws_req.try_consume().is_some() {
            if ws_phase == WS_IDLE {
                ws_phase = WS_DRAIN;
                ws_set = 0;
                ws_pass_found = false;
                ws_activity = false;
                ws_req_count = ws_req_count.wrapping_add(1);
            } else {
                ws_refused_count = ws_refused_count.wrapping_add(1);
            }
        }
        // A resume arriving while the done emission is held
        // stays in pending until done delivers (next cycle
        // at the latest once the sink is ready).
        if !(ws_phase == WS_DONE && ws_done_pending)
            && self.pending_ws_resume.try_consume().is_some()
        {
            if ws_phase == WS_DONE && !ws_done_pending {
                ws_phase = WS_IDLE;
                ws_set = 0;
                ws_resume_count = ws_resume_count.wrapping_add(1);
            } else if ws_phase == WS_DRAIN || ws_phase == WS_SCAN {
                // No cancel: the sequence runs to done.
                ws_refused_count = ws_refused_count.wrapping_add(1);
            }
        }
        let mut ws_perm_seen = false;

        // Working copies of small control tables (mutated across the 5 phases,
        // committed atomically in #[commit]).
        let mut mshrs = self.state_mshr;
        let mut resvs = self.state_resv;
        let mut next_copyback_seq = self.state_copyback_seq;
        let mut resv_acquire_count = 0usize;
        let mut resv_stale_reject_count = 0usize;
        let mut resv_revoke_count = 0usize;
        let mut resv_wrap_drain_count = 0usize;
        let mut victim_dirty_again_count = 0usize;
        let mut txn_ready_count = 0usize;
        let mut txn_replay_count = 0usize;
        let mut txn_replay_select_count = 0usize;
        let mut wbs = self.state_wb_buf;
        let mut ncs = self.state_nc_slot;
        let mut push_q = self.state_push_q;
        let mut toks = self.state_resp_tok;
        let mut svcs = self.state_svc;
        let mut ads = self.state_ad;
        let mut pf_fb = self.state_pf_fb;
        let mut nc_eps = self.state_nc_ep;
        let mut orders = self.state_order;
        let mut spec_caps = self.state_spec_cap;
        let mut keeps = self.state_keeps;
        let mut ret_load = self.state_ret_load;
        let mut ret_store = self.state_ret_store;
        let mut ret_ack = self.state_ret_ack;
        let mut tok_cursor = self.state_tok_cursor;
        let mut tok_seq = self.state_tok_seq;
        let mut ret_rr_load = self.state_ret_rr_load;
        let mut ret_rr_store = self.state_ret_rr_store;
        // Cluster/bank grant ledger for this cycle (spec 2.2),
        // claimed in rank order by every phase below.
        let mut sched = SchedLedger {
            tag_valid: [[[false; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS],
            tag_line: [[[0; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS],
            tag_write: [[[false; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS],
            tag_exclusive: [[[false; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS],
            pred_claimed: [[[false; NUM_SUBBANKS]; NUM_BANKS]; NUM_CLUSTERS],
            data_valid: [[[[false; 4]; ASSOC]; NUM_BANKS]; NUM_CLUSTERS],
            data_line: [[[[0; 4]; ASSOC]; NUM_BANKS]; NUM_CLUSTERS],
            data_write: [[[[false; 4]; ASSOC]; NUM_BANKS]; NUM_CLUSTERS],
            svc_ports: [0; NUM_CLUSTERS],
            svc_write_ports: [0; NUM_CLUSTERS],
            onerw_violations: 0,
            tag_conflicts: 0,
            data_conflicts: 0,
            svc_deferrals: 0,
        };
        let mut sched_rr_lane = self.state_sched_rr_lane;
        let mut sched_rr_spec = self.state_sched_rr_spec;
        let mut sched_rr_svc = self.state_sched_rr_svc;
        let mut sched_load_losses = self.state_sched_load_losses;
        let mut sched_ctrl_losses = self.state_sched_ctrl_losses;
        let mut sched_store_losses = self.state_sched_store_losses;
        let mut sched_ret_cluster0_count = 0usize;
        let mut sched_ret_cluster1_count = 0usize;
        let mut sched_ret_nc_count = 0usize;
        let mut crit_early_count = 0usize;
        // Hit stages due this cycle advance before intake, so
        // a same-cycle merge/install/snoop decision patches
        // the captured line instead of racing the data read.
        // Data-RAM sector read enables granted this cycle
        // (spec 2.1), folded into probe counters at commit.
        // Their bank data grants claim first: an older pipeline
        // stage is not displaced by younger intake work.
        let mut sector_rd_en = [0u64; PL2_NUM_SECTORS];
        self.hit_stage_advance(
            &mut toks,
            &mut push_q,
            &mut sched,
            cyc,
            false,
            &mut sector_rd_en,
        );
        let mut next_nc_seq = self.state_nc_seq;
        let mut next_write_seq = self.state_write_seq;
        let mut async_wb = self.state_async_wb;
        let mut async_merge = self.state_async_merge;
        let mut pf_tag_sets = [PfTagOp {
            index: 0,
            way: 0,
            src: 0,
            is_ipf: false,
        }; 4];
        let mut pf_tag_set_count = 0usize;
        let mut pf_tag_clears = [SetWay { index: 0, way: 0 }; 4];
        let mut pf_tag_clear_count = 0usize;

        let mut arr_install: Option<ArrInstallOp> = None;
        let mut arr_merge: Option<ArrMergeOp> = None;
        let mut touches = [SetWay { index: 0, way: 0 }; 4];
        let mut touch_count = 0usize;
        let mut dirty_clears = [SetWay { index: 0, way: 0 }; 4];
        let mut dirty_clear_count = 0usize;
        let mut valid_clears = [SetWay { index: 0, way: 0 }; 4];
        let mut valid_clear_count = 0usize;
        let mut pres_d_sets = [SetWay { index: 0, way: 0 }; 4];
        let mut pres_d_set_count = 0usize;
        let mut pres_i_sets = [SetWay { index: 0, way: 0 }; 4];
        let mut pres_i_set_count = 0usize;
        let mut pres_d_clears = [SetWay { index: 0, way: 0 }; 4];
        let mut pres_d_clear_count = 0usize;
        let mut pres_i_clears = [SetWay { index: 0, way: 0 }; 4];
        let mut pres_i_clear_count = 0usize;
        let mut snoops = self.state_snoop;
        let mut dvms = self.state_dvm;
        let mut dvm_hold = self.state_dvm_hold;
        let mut perm_upgs = self.state_perm_upg;
        let mut perm_join = self.state_perm_join;
        let mut perm_join_joined_count = 0usize;
        let mut perm_join_applied_count = 0usize;
        let mut next_perm_upg_id = self.state_perm_upg_id_alloc;
        let mut shared_ops = [SHARED_OP_EMPTY; PL2_SHARED_OPS];
        let mut shared_op_count = 0usize;
        let mut next_snoop_id_alloc = self.state_snoop_id_alloc;
        let mut next_snoop_seq = self.state_snoop_seq;
        let mut pred_trains = [SetWay { index: 0, way: 0 }; 4];
        let mut pred_train_count = 0usize;
        let mut set_wb_err = false;
        let mut set_drain_err = false;
        let mut prefer_unique_unique_count = 0usize;
        let mut prefer_unique_shared_count = 0usize;

        // Track push-suppression lines this cycle (P8).
        let mut suppressed_lines = [0u64; 2];
        let mut suppressed_count = 0usize;

        // Merge Layer-1 intake into working slots.
        let mut work_loads = self.state_held_loads;
        for req in self.pending_load_reqs.drain() {
            let mut i = 0;
            while i < N_RD {
                if work_loads[i].is_none() {
                    work_loads[i] = Some(req);
                    break;
                }
                i += 1;
            }
        }
        let mut work_store = match self.state_held_store {
            Some(s) => Some(s),
            None => self.pending_store_req.try_consume(),
        };
        let mut work_ctrl = match self.state_held_ctrl {
            Some(c) => Some(c),
            None => self.pending_ctrl_cmd.try_consume(),
        };
        // A store-channel offer during scan is drain activity:
        // it can merge/install dirty bytes behind the cursor,
        // so the pass repeats (spec 6.4 drain path).
        let ws_store_seen = work_store.is_some();
        // Platform endpoint-map configure (§§1.5/6.1): a
        // range installs only while no NC slot, endpoint
        // record or NC intake is live, so it can never
        // displace or reclassify a live ordering obligation
        // (§6.2). A same-cycle NC intake also refuses: it
        // classifies against the pre-configure map this
        // cycle. Refusal is counted, map unchanged; an
        // invalid/overlapping range or a full map refuses
        // the same way (`EndpointMap::add` validation).
        let mut endpoint_map = self.state_endpoint_map;
        let mut endpoint_cfg_refused = self.state_endpoint_cfg_refused;
        if let Some(range) = self.pending_endpoint_cfg.try_consume() {
            let mut nc_live = false;
            let mut ci = 0;
            while ci < NUM_NC {
                if ncs[ci].valid {
                    nc_live = true;
                }
                ci += 1;
            }
            let mut ei = 0;
            while ei < 8 {
                if nc_eps[ei].valid {
                    nc_live = true;
                }
                ei += 1;
            }
            let mut li = 0;
            while li < N_RD {
                if let Some(r) = work_loads[li] {
                    if r.memory_type != MEM_TYPE_CACHEABLE {
                        nc_live = true;
                    }
                }
                li += 1;
            }
            if let Some(st) = work_store {
                if st.memory_type != MEM_TYPE_CACHEABLE {
                    nc_live = true;
                }
            }
            let mut ki = 0;
            while ki < PL2_KEEP_DEPTH {
                if keeps[ki].valid && keeps[ki].req.memory_type != MEM_TYPE_CACHEABLE {
                    nc_live = true;
                }
                ki += 1;
            }
            if nc_live {
                endpoint_cfg_refused = endpoint_cfg_refused.wrapping_add(1);
            } else {
                // `add_step` leaves the map unchanged on
                // refusal.
                let (next_map, added) = pure::EndpointMap::<16>::add_step(endpoint_map, range);
                endpoint_map = next_map;
                if added.is_err() {
                    endpoint_cfg_refused = endpoint_cfg_refused.wrapping_add(1);
                }
            }
        }
        // Demand completion intake: exactly one source is
        // live by elaboration config. The CHI completion
        // maps onto the same mem-id correlation as the
        // legacy response (owner_id is the issued mem-id),
        // carrying the returned Resp state and operation so
        // phase 2 can verify the match and install with the
        // returned permission (5.1). A completion from the
        // inactive source is consumed and ignored.
        let legacy_resp = self.pending_mem_resp.try_consume();
        let chi_done = self.pending_chi_done.try_consume();
        let mut resp_state: Option<CohState> = None;
        let mut resp_op: Option<ChiReqOp> = None;
        let mut resp_addr: u64 = 0;
        let mut resp_size: u8 = 0;
        let mem_resp_opt = if self.chi_demand_wire {
            match chi_done {
                Some(done) if done.owner_valid => {
                    resp_state = Some(done.state);
                    resp_op = Some(done.op);
                    resp_addr = pure::key_addr(done.space, done.line_addr);
                    resp_size = done.size;
                    Some(PL2MemResp {
                        id: done.owner_id,
                        data: done.line_data,
                        error: done.resp_err == RespErr::DataError
                            || done.resp_err == RespErr::NonDataError,
                        exok: done.resp_err == RespErr::ExOk,
                    })
                }
                _ => None,
            }
        } else {
            legacy_resp
        };

        // Critical-data bypass intake (spec 3.4): merge the
        // final-verdict beats into the live load entry's
        // fill buffer and stamp the early-return edge.
        // The entry stays ST_MEM_ISSUED: installation, the
        // L1 push and retirement still wait for the full
        // line, and a snoop for the key still orders behind
        // the unsettled entry, so an early return is
        // ordered before any later snoop decision. Only
        // load entries record it; a store acquisition
        // merges at install and its waiters never return
        // from a partial line.
        if let Some(crit) = self.pending_chi_crit.try_consume() {
            if self.chi_demand_wire
                && crit.op == ChiReqOp::ReadClean
                && crit.state != CohState::Invalid
                && crit.beat_mask != 0
            {
                let mut k = 0;
                while k < NUM_MSHRS {
                    if mshrs[k].valid
                        && mshrs[k].phase == TXN_PHASE_ACTIVE
                        && mshrs[k].access_class == CLS_LOAD
                        && mshrs[k].mem_id == crit.owner_id
                        && crit.space == pure::key_space(mshrs[k].line_addr)
                        && (crit.line_addr & ((1u64 << PA_BITS) - 1))
                            == (mshrs[k].line_addr & ((1u64 << PA_BITS) - 1))
                    {
                        let mut byte_mask = 0u64;
                        if crit.beat_mask & 0b01 != 0 {
                            byte_mask |= 0xFFFF_FFFF;
                        }
                        if crit.beat_mask & 0b10 != 0 {
                            byte_mask |= 0xFFFF_FFFF_0000_0000;
                        }
                        mshrs[k].fill_data = pure::merge_masked(
                            &mshrs[k].fill_data,
                            byte_mask,
                            &crit.line_data,
                        );
                        if crit.beat_mask & !mshrs[k].crit_mask != 0 {
                            mshrs[k].crit_cycle = cyc;
                        }
                        mshrs[k].crit_mask |= crit.beat_mask;
                        mshrs[k].fill_state = crit.state;
                        mshrs[k].fill_state_valid = true;
                        break;
                    }
                    k += 1;
                }
            }
        }

        // Joined returned-state drain (spec 5.1): an older
        // joined report applies before this tick's grant,
        // report, merge, CAS and snoop decisions, which all
        // read the staged permission deltas. A resident line
        // takes the state as a delta (at most one such drain
        // per tick, the `PL2_SHARED_OPS` producer bound); a
        // live MSHR fill folds it into the fill state the
        // install will carry, unless the demand-wire return
        // already supplied a newer state, which supersedes
        // the joined report. Entries with neither stay
        // joined; nothing is dropped.
        {
            let mut drained_resident = false;
            let mut ji = 0;
            while ji < PL2_PERM_JOIN_SLOTS {
                if let Some(upd) = perm_join[ji] {
                    let la = pure::line_addr_of(upd.line_addr);
                    let index = pure::extract_index(la, NUM_SETS);
                    let tg = pure::extract_tag(la, idx_bits);
                    let mut res_way: Option<usize> = None;
                    let mut w = 0;
                    while w < ASSOC {
                        if self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] && self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] == tg {
                            res_way = Some(w);
                            break;
                        }
                        w += 1;
                    }
                    if let Some(wy) = res_way {
                        if !drained_resident && shared_op_count < PL2_SHARED_OPS {
                            shared_ops[shared_op_count] = SharedOp {
                                index,
                                way: wy,
                                tag: tg,
                                shared: upd.state == CohState::SharedClean
                                    || upd.state == CohState::SharedDirty,
                                dirty: upd.state == CohState::SharedDirty
                                    || upd.state == CohState::UniqueDirty,
                                apply_dirty: true,
                                after_merge: false,
                            };
                            shared_op_count = shared_op_count.wrapping_add(1);
                            perm_join[ji] = None;
                            perm_join_applied_count = perm_join_applied_count.wrapping_add(1);
                            drained_resident = true;
                        }
                    } else {
                        let mut mk = 0;
                        while mk < NUM_MSHRS {
                            if mshrs[mk].valid
                                && mshrs[mk].line_addr == la
                                && mshrs[mk].state < ST_PUSH_PENDING
                            {
                                if !mshrs[mk].fill_state_valid {
                                    mshrs[mk].fill_state = upd.state;
                                    mshrs[mk].fill_state_valid = true;
                                    perm_join_applied_count =
                                        perm_join_applied_count.wrapping_add(1);
                                }
                                perm_join[ji] = None;
                                break;
                            }
                            mk += 1;
                        }
                    }
                }
                ji += 1;
            }
        }
        // Permission grant/update intake (spec 5.1/5.4): only
        // a grant matching a live presented request by line
        // and identity retires its slot, exactly once; a
        // duplicate, stale or unsolicited grant changes no
        // state. The resident copy is rechecked at grant: a
        // Unique/Shared grant applies to the resident way
        // only (tag-checked again at commit), so a grant for
        // a copy lost to a snoop or replacement neither
        // resurrects it nor releases the held write into it
        // (the write reacquires as a miss). A Shared grant
        // retains the granted Shared state and the held write
        // re-requests with a fresh identity; an Invalid grant
        // retains a still-resident copy (dirty bytes are
        // never discarded by a grant) and likewise
        // re-requests. A grant never drops the dirty
        // obligation: retained dirty is resident-dirty OR
        // granted-dirty, so SC->UC, SD->UD, and a UC grant
        // for an SD resident all keep the obligation until
        // the write merges to UD. An update records the
        // returned state of a resident line, folds into a
        // live fill, or joins for an absent line (below).
        if let Some(grant) = self.pending_perm_grant.try_consume() {
            ws_perm_seen = true;
            let la = pure::line_addr_of(grant.line_addr);
            let mut matched = false;
            let mut ui = 0;
            while ui < PL2_PERM_UPG_SLOTS {
                if perm_upgs[ui].valid
                    && perm_upgs[ui].sent
                    && perm_upgs[ui].line_addr == la
                    && perm_upgs[ui].upgrade_id == grant.upgrade_id
                {
                    perm_upgs[ui] = PERM_UPG_SLOT_EMPTY;
                    matched = true;
                    break;
                }
                ui += 1;
            }
            if matched {
                // The grant is the newer permission event for
                // the line: a joined report must not drain
                // over it on a later tick.
                let mut ji = 0;
                while ji < PL2_PERM_JOIN_SLOTS {
                    if let Some(upd) = perm_join[ji] {
                        if pure::line_addr_of(upd.line_addr) == la {
                            perm_join[ji] = None;
                        }
                    }
                    ji += 1;
                }
            }
            if matched && grant.granted_state != CohState::Invalid {
                let index = pure::extract_index(la, NUM_SETS);
                let tg = pure::extract_tag(la, idx_bits);
                let mut w = 0;
                while w < ASSOC {
                    if self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] && self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] == tg {
                        if shared_op_count < PL2_SHARED_OPS {
                            shared_ops[shared_op_count] = SharedOp {
                                index,
                                way: w,
                                tag: tg,
                                shared: grant.granted_state == CohState::SharedClean
                                    || grant.granted_state == CohState::SharedDirty,
                                // Only a granted dirty obligation
                                // is applied; resident dirty and
                                // a same-tick merge dirty are
                                // never cleared by a grant.
                                dirty: true,
                                apply_dirty: grant.granted_state == CohState::SharedDirty
                                    || grant.granted_state == CohState::UniqueDirty,
                                after_merge: false,
                            };
                            shared_op_count = shared_op_count.wrapping_add(1);
                        }
                        break;
                    }
                    w += 1;
                }
            }
        }
        if let Some(upd) = self.pending_perm_update.try_consume() {
            // Returned-state join (spec 5.1, see
            // `PermUpdate`): resident applies at once, a live
            // MSHR fill folds the state into the install, an
            // absent line joins bounded with backpressure at
            // the intake. The newest report for a line
            // supersedes any joined one; an Invalid report
            // retires the join and creates no copy.
            let la = pure::line_addr_of(upd.line_addr);
            let mut ji = 0;
            while ji < PL2_PERM_JOIN_SLOTS {
                if let Some(joined) = perm_join[ji] {
                    if pure::line_addr_of(joined.line_addr) == la {
                        perm_join[ji] = None;
                    }
                }
                ji += 1;
            }
            ws_perm_seen = true;
            if upd.state != CohState::Invalid {
                let index = pure::extract_index(la, NUM_SETS);
                let tg = pure::extract_tag(la, idx_bits);
                let mut res_way: Option<usize> = None;
                let mut w = 0;
                while w < ASSOC {
                    if self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] && self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] == tg {
                        res_way = Some(w);
                        break;
                    }
                    w += 1;
                }
                if let Some(wy) = res_way {
                    assert!(
                        shared_op_count < PL2_SHARED_OPS,
                        "PL2CacheCL: permission delta cap below producer bound"
                    );
                    shared_ops[shared_op_count] = SharedOp {
                        index,
                        way: wy,
                        tag: tg,
                        shared: upd.state == CohState::SharedClean
                            || upd.state == CohState::SharedDirty,
                        dirty: upd.state == CohState::SharedDirty
                            || upd.state == CohState::UniqueDirty,
                        apply_dirty: true,
                        after_merge: false,
                    };
                    shared_op_count = shared_op_count.wrapping_add(1);
                } else {
                    let mut folded = false;
                    let mut mk = 0;
                    while mk < NUM_MSHRS {
                        if mshrs[mk].valid
                            && mshrs[mk].line_addr == la
                            && mshrs[mk].state < ST_PUSH_PENDING
                        {
                            mshrs[mk].fill_state = upd.state;
                            mshrs[mk].fill_state_valid = true;
                            perm_join_applied_count = perm_join_applied_count.wrapping_add(1);
                            folded = true;
                            break;
                        }
                        mk += 1;
                    }
                    if !folded {
                        let mut slot: Option<usize> = None;
                        let mut ji2 = 0;
                        while ji2 < PL2_PERM_JOIN_SLOTS {
                            if perm_join[ji2].is_none() {
                                slot = Some(ji2);
                                break;
                            }
                            ji2 += 1;
                        }
                        let si = slot
                            .expect("PL2CacheCL: perm update intake granted without join capacity");
                        perm_join[si] = Some(PermUpdate {
                            space: pure::key_space(la),
                            line_addr: la,
                            state: upd.state,
                        });
                        perm_join_joined_count = perm_join_joined_count.wrapping_add(1);
                    }
                }
            }
        }
        // DVM part intake (spec 5.3): join a live identity or
        // allocate; a new identity with no free slot holds.
        // No data tag lookup occurs for a DVM operation.
        {
            let mut parts = [None; 8];
            let mut part_count = 0usize;
            let mut hi = 0;
            while hi < 4 {
                if let Some(r) = dvm_hold[hi] {
                    parts[part_count] = Some(r);
                    part_count = part_count.wrapping_add(1);
                    dvm_hold[hi] = None;
                }
                hi += 1;
            }
            for r in self.pending_ext_dvm.drain() {
                if part_count < 8 {
                    parts[part_count] = Some(r);
                    part_count = part_count.wrapping_add(1);
                }
            }
            let mut pi = 0;
            while pi < part_count {
                let req = parts[pi].expect("dvm part");
                assert!(req.part <= 1, "PL2CacheCL: DVM part out of range");
                assert!(req.op <= DVM_OP_SYNC, "PL2CacheCL: DVM op out of range");
                let mut joined = false;
                let mut di = 0;
                while di < PL2_DVM_SLOTS {
                    if dvms[di].valid && dvms[di].dvm_id == req.dvm_id {
                        assert!(
                            dvms[di].op == req.op && dvms[di].tid == req.tid,
                            "PL2CacheCL: DVM parts disagree on op/tid"
                        );
                        if req.part == 0 {
                            dvms[di].part0 = true;
                        } else {
                            dvms[di].part1 = true;
                        }
                        joined = true;
                        break;
                    }
                    di += 1;
                }
                if !joined {
                    let mut alloc = false;
                    let mut di = 0;
                    while di < PL2_DVM_SLOTS {
                        if !dvms[di].valid {
                            dvms[di] = DvmSlot {
                                valid: true,
                                dvm_id: req.dvm_id,
                                op: req.op,
                                tid: req.tid,
                                addr: req.addr,
                                part0: req.part == 0,
                                part1: req.part == 1,
                                sent: false,
                                acked: false,
                            };
                            alloc = true;
                            break;
                        }
                        di += 1;
                    }
                    if !alloc {
                        let mut hi = 0;
                        let mut held = false;
                        while hi < 4 {
                            if dvm_hold[hi].is_none() {
                                dvm_hold[hi] = Some(req);
                                held = true;
                                break;
                            }
                            hi += 1;
                        }
                        assert!(held, "PL2CacheCL: DVM hold overflow");
                    }
                }
                pi += 1;
            }
        }
        if let Some(tid) = self.pending_dvm_tlbi_complete.try_consume() {
            let mut di = 0;
            while di < PL2_DVM_SLOTS {
                if dvms[di].valid
                    && dvms[di].op == DVM_OP_TLBI
                    && dvms[di].sent
                    && !dvms[di].acked
                    && dvms[di].tid == tid
                {
                    dvms[di].acked = true;
                    break;
                }
                di += 1;
            }
        }
        if let Some(ack) = self.pending_dvm_ic_ack.try_consume() {
            if ack.flush_ack {
                let mut di = 0;
                while di < PL2_DVM_SLOTS {
                    if dvms[di].valid
                        && (dvms[di].op == DVM_OP_IC_INV_PHYS || dvms[di].op == DVM_OP_IC_INV_VIRT)
                        && dvms[di].sent
                        && !dvms[di].acked
                    {
                        dvms[di].acked = true;
                        break;
                    }
                    di += 1;
                }
            }
        }

        // External snoop acceptance (spec 5.3): allocate before
        // intake so same-cycle demands for the key block behind
        // the snoop order point.
        if let Some(req) = self.pending_ext_snoop.try_consume() {
            assert!(
                req.snoop_id != RELEASE_ID_NONE,
                "PL2CacheCL: external snoop carries the no-ack sentinel identity"
            );
            let mut free: Option<usize> = None;
            let mut i = 0;
            while i < PL2_SNOOP_SLOTS {
                if snoops[i].valid {
                    assert!(
                        snoops[i].snoop_id != req.snoop_id,
                        "PL2CacheCL: duplicate live snoop identity"
                    );
                } else if free.is_none() {
                    free = Some(i);
                }
                i += 1;
            }
            let fi = free.expect("PL2CacheCL: snoop intake granted without a slot");
            let seq = next_snoop_seq;
            next_snoop_seq = next_snoop_seq.wrapping_add(1);
            snoops[fi] = SnoopSlot {
                valid: true,
                seq,
                kind: SNOOP_KIND_EXT,
                stage: SNOOP_STAGE_WAIT_ORDER,
                line_addr: pure::line_addr_of(req.line_addr),
                snoop_id: req.snoop_id,
                op: req.op,
                ret_to_src: req.ret_to_src,
                prefer_unique_grant: req.prefer_unique_grant,
                do_not_go_to_sd: req.do_not_go_to_sd,
                ..SNOOP_SLOT_EMPTY
            };
        }

        // Rank-1 snoop grant (spec 2.2/5.3): the scheduler
        // checks the shared tag subbank, transaction entries,
        // victim records and local writes in parallel. A snoop
        // whose same-line hazards have cleared claims its tag
        // subbank before every lower rank; a hazard-blocked
        // snoop claims nothing, so older compulsory work keeps
        // progressing between snoop bursts. Snoops claim in
        // acceptance order; a loser defers its decision.
        let mut snoop_granted = [false; PL2_SNOOP_SLOTS];
        {
            let mut claimed_snoop = [false; PL2_SNOOP_SLOTS];
            let mut round = 0usize;
            while round < PL2_SNOOP_SLOTS {
                let mut pick: Option<usize> = None;
                let mut si2 = 0usize;
                while si2 < PL2_SNOOP_SLOTS {
                    if !claimed_snoop[si2]
                        && snoops[si2].valid
                        && snoops[si2].kind == SNOOP_KIND_EXT
                        && snoops[si2].stage == SNOOP_STAGE_WAIT_ORDER
                    {
                        let better = match pick {
                            None => true,
                            Some(b) => snoops[si2].seq < snoops[b].seq,
                        };
                        if better {
                            pick = Some(si2);
                        }
                    }
                    si2 += 1;
                }
                let sidx2 = match pick {
                    Some(v) => v,
                    None => break,
                };
                claimed_snoop[sidx2] = true;
                round += 1;
                let la2 = snoops[sidx2].line_addr;
                let mut hazard = false;
                let mut oi2 = 0usize;
                while oi2 < PL2_SNOOP_SLOTS {
                    if oi2 != sidx2
                        && snoops[oi2].valid
                        && snoops[oi2].line_addr == la2
                        && snoops[oi2].seq < snoops[sidx2].seq
                    {
                        hazard = true;
                    }
                    oi2 += 1;
                }
                let mut mk2 = 0usize;
                while mk2 < NUM_MSHRS {
                    if mshrs[mk2].valid
                        && mshrs[mk2].line_addr == la2
                        && mshrs[mk2].phase < TXN_PHASE_RETIRE
                    {
                        hazard = true;
                    }
                    mk2 += 1;
                }
                let mut wk2 = 0usize;
                while wk2 < NUM_WB {
                    if wbs[wk2].valid
                        && wbs[wk2].line_addr == la2
                        && pure::is_copyback_op(wbs[wk2].chi_op)
                    {
                        hazard = true;
                    }
                    wk2 += 1;
                }
                // Local writes: a held unpermissioned write is
                // excluded from the snoop order point (5.4) and
                // does not block the grant; a merged write is
                // already in the resident copy.
                if !hazard {
                    let index2 = pure::extract_index(la2, NUM_SETS);
                    snoop_granted[sidx2] =
                        self.sched_tag_claim(&mut sched, index2, la2, false);
                }
            }
        }
        // Rank-1 snoop completion capture (spec 2.2/5.3): a
        // slot whose acknowledgments have latched still needs
        // its tag/data capture grant in the snoop phase below
        // before presence clears and the slot frees. Claim it
        // here, ahead of every aged/rank-3 claim: the aged
        // fill install and the hint capture waiting on that
        // install both name the same tag subbank, and either
        // claim renewed every cycle starves the withdrawal
        // completion its own progress waits for (presence
        // never clears, the install never lands, the hint
        // never captures). Claims run in acceptance order; a
        // loser retries next cycle with acks latched. The
        // snoop phase peek coalesces with this same-line
        // grant, so the capture completes this cycle.
        {
            let mut claimed_done = [false; PL2_SNOOP_SLOTS];
            let mut round = 0usize;
            while round < PL2_SNOOP_SLOTS {
                let mut pick: Option<usize> = None;
                let mut si2 = 0usize;
                while si2 < PL2_SNOOP_SLOTS {
                    if !claimed_done[si2]
                        && snoops[si2].valid
                        && snoops[si2].stage == SNOOP_STAGE_WAIT_ACK
                        && snoops[si2].ack_i
                        && snoops[si2].ack_d
                    {
                        let better = match pick {
                            None => true,
                            Some(b) => snoops[si2].seq < snoops[b].seq,
                        };
                        if better {
                            pick = Some(si2);
                        }
                    }
                    si2 += 1;
                }
                let sidx2 = match pick {
                    Some(v) => v,
                    None => break,
                };
                claimed_done[sidx2] = true;
                round += 1;
                let _ = self.sched_fresh_claim(&mut sched, snoops[sidx2].line_addr, 0xF);
            }
        }
        // Prerequisite work on a subbank (a held drain that
        // must merge, a live permission upgrade that must
        // retire) keeps its grant path: an aged claim must
        // not block the very work its own progress waits for.
        // Prerequisite subbank list (one held drain plus
        // every live permission upgrade); a list, not a
        // per-RAM array, so no derived array length is
        // spelled from the geometry parameters.
        let mut prereq_rams = [0usize; 1 + PL2_PERM_UPG_SLOTS];
        let mut prereq_count = 0usize;
        if let Some(st0) = work_store {
            if st0.memory_type == MEM_TYPE_CACHEABLE {
                prereq_rams[prereq_count] = pure::sched_tag_ram_geom(
                    pure::extract_index(st0.phys_addr, NUM_SETS),
                    NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS,
                );
                prereq_count += 1;
            }
        }
        {
            let mut ui = 0usize;
            while ui < PL2_PERM_UPG_SLOTS {
                if perm_upgs[ui].valid {
                    prereq_rams[prereq_count] = pure::sched_tag_ram_geom(
                        pure::extract_index(perm_upgs[ui].line_addr, NUM_SETS),
                        NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS,
                    );
                    prereq_count += 1;
                }
                ui += 1;
            }
        }
        // Aged maintenance (rank 2 after AgeLimit losses)
        // claims its tag subbank before ordinary rank-3
        // intake, so a contested subbank cannot starve it
        // (spec 2.2). The tag claim is not gated on the data
        // sectors or the service port: an older hit data
        // stage may hold a sector RAM this cycle, and gating
        // the tag claim on it let a demand stream renew that
        // data claim every cycle and starve the command past
        // AgeLimit. With the tag claimed, new intake on the
        // subbank blocks, the in-flight hit stages drain in
        // bounded cycles, and the data claim then lands. The
        // data sectors and the write-capable service port
        // are each claimed in the same rank-2 step when
        // available, so a drain/keep stream on the cluster
        // cannot spend the port while the command waits for
        // data; the command itself still waits for tag, data
        // and port before it proceeds, and the maintenance
        // gate below spends these claims instead of
        // re-arbitrating against its own write claims.
        let mut ctrl_sched_granted = false;
        let mut ctrl_svc_claimed = false;
        let mut ctrl_aged_tag_claimed = false;
        let mut ctrl_aged_data_claimed = false;
        if sched_ctrl_losses as usize >= PL2_AGE_LIMIT {
            if let Some(cmd0) = work_ctrl {
                let la0 = pure::line_addr_of(cmd0.line_addr);
                let index0 = pure::extract_index(la0, NUM_SETS);
                // No reservation while the command itself
                // cannot proceed: a same-line MSHR/writeback/
                // held store/upgrade/A-D hazard (the
                // maintenance gate's own hazard set) or a
                // pending hit tag stage for a FLUSH/INVAL
                // must clear first, and each of those steps
                // needs the subbank/port this claim would
                // take. Reserving anyway deadlocks the pair
                // (command waits hazard, hazard waits claim).
                let mut ctrl_hazard = false;
                {
                    let mut hk = 0usize;
                    while hk < NUM_MSHRS {
                        if mshrs[hk].valid && mshrs[hk].line_addr == la0 {
                            ctrl_hazard = true;
                        }
                        hk += 1;
                    }
                    let mut hw = 0usize;
                    while hw < NUM_WB {
                        if wbs[hw].valid && wbs[hw].line_addr == la0 {
                            ctrl_hazard = true;
                        }
                        hw += 1;
                    }
                    if let Some(st0) = work_store {
                        if st0.memory_type == MEM_TYPE_CACHEABLE
                            && pure::line_addr_of(st0.phys_addr) == la0
                        {
                            ctrl_hazard = true;
                        }
                    }
                    let mut ui = 0usize;
                    while ui < PL2_PERM_UPG_SLOTS {
                        if perm_upgs[ui].valid
                            && perm_upgs[ui].line_addr == la0
                        {
                            ctrl_hazard = true;
                        }
                        ui += 1;
                    }
                    let mut ak = 0usize;
                    while ak < 2 {
                        if ads[ak].valid
                            && !ads[ak].done
                            && pure::line_addr_of(ads[ak].paddr) == la0
                        {
                            ctrl_hazard = true;
                        }
                        ak += 1;
                    }
                    if cmd0.op == CBO_FLUSH
                        || cmd0.op == CBO_INVAL
                        || cmd0.op == CBO_INVAL_DESTRUCTIVE
                    {
                        let mut ti = 0usize;
                        while ti < RESP_SLOTS {
                            if toks[ti].valid
                                && toks[ti].kind == TOK_LOAD
                                && toks[ti].stage == TOK_STAGE_TAG
                                && pure::line_addr_of(toks[ti].phys_addr)
                                    == la0
                            {
                                ctrl_hazard = true;
                            }
                            ti += 1;
                        }
                    }
                }
                if !ctrl_hazard
                    && !self.snoop_blocked(&snoops, la0)
                    && !pure::sched_ram_listed(pure::sched_tag_ram_geom(index0, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS), &prereq_rams, prereq_count)
                {
                    let tg0 = pure::extract_tag(la0, idx_bits);
                    let way0 = self.sched_resident_way(index0, tg0);
                    if self.sched_tag_claim(&mut sched, index0, la0, true) {
                        ctrl_aged_tag_claimed = true;
                        ctrl_aged_data_claimed = match way0 {
                            Some(wy) => self.sched_data_claim(
                                &mut sched, index0, wy, 0xF, la0, true,
                            ),
                            None => true,
                        };
                        let cluster0 =
                            pure::sched_cluster_geom(index0, NUM_CLUSTERS);
                        if self.sched_svc_peek(&sched, cluster0, true) {
                            let _ =
                                self.sched_svc_claim(&mut sched, cluster0, true);
                            ctrl_svc_claimed = true;
                        }
                        ctrl_sched_granted =
                            ctrl_aged_data_claimed && ctrl_svc_claimed;
                    }
                }
            }
        }

        let mut aged_install_granted: Option<usize> = None;
        let mut aged_install_data_granted = false;
        let mut aged_ad_granted = [false; 2];
        // Service ports reserved by the aged claim below:
        // the service arbitration spends the reservation
        // instead of re-arbitrating against drain/keep/
        // maintenance occupancy counted before it.
        let mut aged_svc_port = [false; 32];
        let mut aged_ad_port = [false; 2];
        let mut store_aged_granted = false;
        let mut store_aged_data_ok = false;
        let mut store_aged_svc_claimed = false;
        // Aged compulsory work (rank 2, spec 2.2) claims its
        // tag subbank -- and, where the way is known, its data
        // sectors and service port -- before ordinary rank-3
        // intake, in this order: aged fill install, aged
        // store/drain, aged load lanes/keeps, aged instruction/
        // MMU service, aged A/D. (Aged maintenance claims
        // above.) Equal-rank order among these classes is a
        // judgment call; what the bound needs is that every
        // aged class claims before every rank-3 phase, which
        // the phase order alone did not give: the store phase
        // preceded load arbitration, so a drain stream starved
        // an aged lane, and service-port counts were spent by
        // rank-3 keeps/drains/maintenance before the service
        // arbitration saw an aged instruction/MMU/A-D entry.
        // A claim that fails (rank-1 snoop, prerequisite work,
        // an older hit data stage) retries next cycle; those
        // holders are bounded steps, and new rank-3 work on
        // the subbank is blocked by the aged claim meanwhile.
        {
            // Aged fills, oldest fill first: try each aged
            // fill in age order until one claims, so a snoop
            // on the oldest fill's subbank does not leave a
            // younger aged fill unclaimed (and uninstalled)
            // cycle after cycle. The fill claim is not
            // prerequisite-skipped: install is one bounded
            // step and is itself the prerequisite of its
            // service/demand waiters and of a miss drain
            // that cannot attach to a settling entry, so
            // skipping it for a drain on the subbank
            // deadlocks or starves exactly that work.
            let mut tried_fill = [false; NUM_MSHRS];
            let mut fill_round = 0usize;
            while fill_round < NUM_MSHRS && aged_install_granted.is_none() {
                fill_round += 1;
                let mut pick: Option<usize> = None;
                let mut mk3 = 0usize;
                while mk3 < NUM_MSHRS {
                    if !tried_fill[mk3]
                        && mshrs[mk3].valid
                        && (mshrs[mk3].phase == TXN_PHASE_SETTLE
                            || mshrs[mk3].phase == TXN_PHASE_REPLAY)
                        && cyc.wrapping_sub(mshrs[mk3].fill_done_cycle) as usize
                            >= PL2_AGE_LIMIT
                    {
                        let better = match pick {
                            None => true,
                            Some(b) => {
                                mshrs[mk3].fill_done_cycle
                                    < mshrs[b].fill_done_cycle
                            }
                        };
                        if better {
                            pick = Some(mk3);
                        }
                    }
                    mk3 += 1;
                }
                let mk3 = match pick {
                    Some(v) => v,
                    None => break,
                };
                tried_fill[mk3] = true;
                if self.sched_tag_claim(
                    &mut sched, mshrs[mk3].index, mshrs[mk3].line_addr, true,
                ) {
                    aged_install_granted = Some(mk3);
                    // Claim the install data sectors too, so a
                    // demand stream hitting the victim way
                    // cannot defer the aged install through the
                    // data peek after the tag claim succeeded.
                    let way = if mshrs[mk3].resv.valid {
                        Some(mshrs[mk3].resv.way)
                    } else {
                        self.sched_resident_way(mshrs[mk3].index, mshrs[mk3].tag)
                    };
                    aged_install_data_granted = match way {
                        Some(wy) => self.sched_data_claim(
                            &mut sched,
                            mshrs[mk3].index,
                            wy,
                            0xF,
                            mshrs[mk3].line_addr,
                            true,
                        ),
                        None => false,
                    };
                }
            }
            // Aged store/drain: claim before aged service, so
            // an aged instruction/MMU stream naming this
            // subbank cannot starve the drain indefinitely.
            // The claim reserves the write-capable service
            // port with the tag/data grants, in the stated
            // rank-2 order (drain before service/A-D):
            // without the port reservation an aged service
            // or A-D claim on another subbank of the cluster
            // spends the port every cycle, the prerequisite
            // drain never merges, and every aged claim its
            // subbank blocks waits forever.
            if sched_store_losses as usize >= PL2_AGE_LIMIT {
                if let Some(st0) = work_store {
                    if st0.memory_type == MEM_TYPE_CACHEABLE
                        && !(st0.line_mask == 0
                            && self.snoop_blocked(
                                &snoops,
                                pure::line_addr_of(st0.phys_addr),
                            ))
                    {
                        let la = pure::line_addr_of(st0.phys_addr);
                        let index = pure::extract_index(la, NUM_SETS);
                        let tg = pure::extract_tag(la, idx_bits);
                        let way = self.sched_resident_way(index, tg);
                        let sectors = if st0.line_mask != 0 {
                            pure::sched_sector_mask(st0.line_mask)
                        } else if st0.cbo_type == CBO_CLEAN
                            || st0.cbo_type == CBO_FLUSH
                            || st0.cbo_type == CBO_INVAL
                            || st0.cbo_type == CBO_INVAL_DESTRUCTIVE
                        {
                            0xF
                        } else {
                            pure::sched_span_sectors(
                                pure::byte_offset(st0.phys_addr),
                                st0.size as usize,
                            )
                        };
                        if self.sched_tag_claim(&mut sched, index, la, true) {
                            store_aged_granted = true;
                            store_aged_data_ok = match way {
                                Some(wy) => self.sched_data_claim(
                                    &mut sched, index, wy, sectors, la, true,
                                ),
                                None => true,
                            };
                            let cluster =
                                pure::sched_cluster_geom(index, NUM_CLUSTERS);
                            if self.sched_svc_peek(&sched, cluster, true) {
                                let _ = self
                                    .sched_svc_claim(&mut sched, cluster, true);
                                store_aged_svc_claimed = true;
                            }
                        }
                    }
                }
            }
            // Aged load lanes and keeps: pre-claim the tag
            // subbank so the store phase (which precedes load
            // arbitration) cannot take it from rank-2 work.
            // The load arbitration claim then coalesces with
            // this read claim for the same line.
            let mut li3 = 0usize;
            while li3 < N_RD {
                if sched_load_losses[li3] as usize >= PL2_AGE_LIMIT {
                    if let Some(r) = work_loads[li3] {
                        if r.memory_type == MEM_TYPE_CACHEABLE {
                            let la = pure::line_addr_of(r.phys_addr);
                            let index = pure::extract_index(la, NUM_SETS);
                            let _ = self.sched_tag_claim(
                                &mut sched, index, la, false,
                            );
                        }
                    }
                }
                li3 += 1;
            }
            let mut tried_keep = [false; PL2_KEEP_DEPTH];
            let mut keep_round = 0usize;
            while keep_round < PL2_KEEP_DEPTH {
                keep_round += 1;
                let mut pick: Option<usize> = None;
                let mut kk = 0usize;
                while kk < PL2_KEEP_DEPTH {
                    if !tried_keep[kk]
                        && keeps[kk].valid
                        && cyc.wrapping_sub(keeps[kk].base_cycle) as usize
                            >= PL2_AGE_LIMIT
                    {
                        let better = match pick {
                            None => true,
                            Some(b) => keeps[kk].base_cycle < keeps[b].base_cycle,
                        };
                        if better {
                            pick = Some(kk);
                        }
                    }
                    kk += 1;
                }
                let kk = match pick {
                    Some(v) => v,
                    None => break,
                };
                tried_keep[kk] = true;
                let la = pure::line_addr_of(keeps[kk].req.phys_addr);
                let index = pure::extract_index(la, NUM_SETS);
                let _ = self.sched_tag_claim(&mut sched, index, la, false);
            }
            // Aged instruction/MMU service, then aged A/D
            // (equal-rank order: maintenance, fill, drain,
            // lane/keep, service, A/D): candidates reserve
            // tag, data and service port together,
            // peek-all-claim-all, oldest first within each
            // class, so no partial claim blocks other work
            // while its owner still loses the port, and no
            // rank-3 drain/keep/maintenance occupancy can
            // spend the port before the service arbitration.
            // A waiter merged into (or a hint waiting on) a
            // live acquisition is port-free and reserves
            // nothing. This is the one aged service/A-D
            // reservation mechanism; the arbitration below
            // spends it without a second charge.
            // The A/D engine runs only its oldest live
            // entry, so only that entry may reserve: a
            // younger aged A/D reservation is spent by no
            // progress step and, renewed every cycle, takes
            // the cluster write port from the prerequisite
            // drain the head entry waits behind.
            let mut aged_ad_head: Option<usize> = None;
            {
                let mut ai = 0usize;
                while ai < 2 {
                    if ads[ai].valid && !ads[ai].done {
                        let better = match aged_ad_head {
                            None => true,
                            Some(h) => {
                                ads[ai].accept_cycle < ads[h].accept_cycle
                            }
                        };
                        if better {
                            aged_ad_head = Some(ai);
                        }
                    }
                    ai += 1;
                }
            }
            // Aged prefetch claims last, after instruction/
            // MMU and A/D: a hint is rank 5 while young, but
            // after AgeLimit waiting for the service grant
            // it enters the aged claim order, or a sustained
            // demand stream on its subbank starves it until
            // quiesce. Its progress step then allocates,
            // merges, captures or drops exactly once.
            let mut aged_attempted = [false; 34];
            let mut aged_class_pass = 0usize;
            while aged_class_pass < 3 {
                aged_class_pass += 1;
                let mut aged_round = 0usize;
                while aged_round < 34 {
                    aged_round += 1;
                    let mut pick: Option<usize> = None;
                    let mut pick_age = u64::MAX;
                    let mut cand = 0usize;
                    while cand < 34 {
                        if !aged_attempted[cand]
                            && ((aged_class_pass == 2) == (cand >= 32))
                        {
                            let accept: Option<u64> = if cand < 32 {
                                let sv = svcs[cand];
                                if sv.valid
                                    && !sv.done
                                    && ((aged_class_pass == 1
                                        && (sv.kind == SVC_IC
                                            || sv.kind == SVC_MMU_RD))
                                        || (aged_class_pass == 3
                                            && (sv.kind == SVC_IPF
                                                || sv.kind == SVC_DPF)))
                                    && cyc.wrapping_sub(sv.accept_cycle) as usize
                                        >= PL2_AGE_LIMIT
                                    && !self.snoop_blocked(
                                        &snoops,
                                        pure::line_addr_of(sv.paddr),
                                    )
                                {
                                    Some(sv.accept_cycle)
                                } else {
                                    None
                                }
                            } else {
                                let ad = ads[cand - 32];
                                if ad.valid
                                    && !ad.done
                                    && aged_ad_head == Some(cand - 32)
                                    && cyc.wrapping_sub(ad.accept_cycle) as usize
                                        >= PL2_AGE_LIMIT
                                {
                                    Some(ad.accept_cycle)
                                } else {
                                    None
                                }
                            };
                            if let Some(acc) = accept {
                                if acc < pick_age {
                                    pick = Some(cand);
                                    pick_age = acc;
                                }
                            }
                        }
                        cand += 1;
                    }
                    let cand = match pick {
                        Some(v) => v,
                        None => break,
                    };
                    aged_attempted[cand] = true;
                    let (addr, write, sectors) = if cand < 32 {
                        let sv = svcs[cand];
                        // Port-free waiter on a live acquisition:
                        // reserve nothing until the fill lands.
                        let mut waiting = false;
                        if sv.merged_waiting || sv.fill_waiting {
                            let mut mk = 0;
                            while mk < NUM_MSHRS {
                                if mshrs[mk].valid
                                    && mshrs[mk].line_addr
                                        == pure::line_addr_of(sv.paddr)
                                    && mshrs[mk].phase < TXN_PHASE_SETTLE
                                    && mshrs[mk].state < ST_FILL_DONE
                                {
                                    waiting = true;
                                    break;
                                }
                                mk += 1;
                            }
                        }
                        if waiting {
                            continue;
                        }
                        (
                            sv.paddr,
                            false,
                            if sv.kind == SVC_MMU_RD {
                                pure::sched_span_sectors(pure::byte_offset(sv.paddr), 8)
                            } else if (sv.kind == SVC_IPF
                                || sv.kind == SVC_DPF)
                                && sv.dest == PF_DEST_PL2
                            {
                                0
                            } else {
                                0xF
                            },
                        )
                    } else {
                        let ad = ads[cand - 32];
                        (
                            ad.paddr,
                            true,
                            pure::sched_span_sectors(pure::byte_offset(ad.paddr), 8),
                        )
                    };
                    let la = pure::line_addr_of(addr);
                    let index = pure::extract_index(la, NUM_SETS);
                    // Priority transfers to a prerequisite
                    // only for work that waits on it (spec
                    // 2.2): an aged service/A-D entry on a
                    // prerequisite subbank but a different
                    // line does not wait for the held drain,
                    // and skipping its claim lets a drain
                    // stream starve it past any bound while
                    // each drain completes. Skip only the
                    // entries whose own progress is blocked
                    // this cycle -- A/D behind a same-line
                    // held drain or live upgrade, service
                    // whose demand acquisition admission
                    // would refuse with no resident/MSHR/
                    // writeback cover -- whose reservation
                    // would be spent by no progress step and
                    // would block the prerequisite itself.
                    let mut cand_blocked = false;
                    if cand >= 32 {
                        if let Some(st0) = work_store {
                            if st0.memory_type == MEM_TYPE_CACHEABLE
                                && pure::line_addr_of(st0.phys_addr) == la
                            {
                                cand_blocked = true;
                            }
                        }
                        let mut ui = 0usize;
                        while ui < PL2_PERM_UPG_SLOTS {
                            if perm_upgs[ui].valid
                                && perm_upgs[ui].line_addr == la
                            {
                                cand_blocked = true;
                            }
                            ui += 1;
                        }
                    } else if aged_class_pass == 1
                        && pure::sched_ram_listed(
                            pure::sched_tag_ram_geom(
                                index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS,
                            ),
                            &prereq_rams,
                            prereq_count,
                        )
                    {
                        let tg0 = pure::extract_tag(la, idx_bits);
                        let mut cover_live =
                            self.sched_resident_way(index, tg0).is_some();
                        let mut mk = 0usize;
                        while mk < NUM_MSHRS {
                            if mshrs[mk].valid && mshrs[mk].line_addr == la {
                                cover_live = true;
                            }
                            mk += 1;
                        }
                        let mut wk = 0usize;
                        while wk < NUM_WB {
                            if wbs[wk].valid && wbs[wk].line_addr == la {
                                cover_live = true;
                            }
                            wk += 1;
                        }
                        if !cover_live {
                            let mut free_n = 0usize;
                            let mut demand_occ = 0usize;
                            let mut write_occ = 0usize;
                            let mut fj = 0usize;
                            while fj < NUM_MSHRS {
                                if !mshrs[fj].valid {
                                    free_n = free_n.wrapping_add(1);
                                } else if mshrs[fj].access_class == CLS_STORE {
                                    write_occ = write_occ.wrapping_add(1);
                                } else if mshrs[fj].pf_kind == 0
                                    || mshrs[fj].pf_promoted
                                {
                                    demand_occ = demand_occ.wrapping_add(1);
                                }
                                fj += 1;
                            }
                            if !pure::alloc_admitted(
                                ALLOC_DEMAND,
                                free_n,
                                demand_occ,
                                write_occ,
                                NUM_MSHRS,
                            ) {
                                cand_blocked = true;
                            }
                        }
                    }
                    if cand_blocked {
                        continue;
                    }
                    let cluster = pure::sched_cluster_geom(index, NUM_CLUSTERS);
                    let tg = pure::extract_tag(la, idx_bits);
                    let res_way = self.sched_resident_way(index, tg);
                    let data_ok = match res_way {
                        Some(wy) => {
                            self.sched_data_peek(&sched, index, wy, sectors, la, write)
                        }
                        None => true,
                    };
                    if data_ok
                        && self.sched_tag_peek(&sched, index, la, write)
                        && self.sched_svc_peek(&sched, cluster, write)
                    {
                        let _ = self.sched_svc_claim(&mut sched, cluster, write);
                        let _ = self.sched_tag_claim(&mut sched, index, la, write);
                        if let Some(wy) = res_way {
                            let _ = self.sched_data_claim(
                                &mut sched, index, wy, sectors, la, write,
                            );
                        }
                        if cand < 32 {
                            aged_svc_port[cand] = true;
                        } else {
                            aged_ad_port[cand - 32] = true;
                            aged_ad_granted[cand - 32] = true;
                        }
                    }
                }
            }
        }

        // Aged service emission (rank 2 compulsory
        // response capture, spec 2.2): a done instruction/
        // MMU/prefetch-push entry still needs its
        // fresh-at-response tag/data grant at emission,
        // after every intake claim that cycle. Without an
        // aged reservation here, each new aged claim takes
        // the subbank ahead of the emission and a done
        // entry starves while younger work completes.
        // Claim the oldest aged done entry per emission
        // channel before ordinary intake; the emission
        // claim then coalesces with this same-line grant.
        {
            let mut claimed_chan = [false; 3];
            let mut tried_emit = [false; 32];
            let mut emit_round = 0usize;
            while emit_round < 32 {
                emit_round += 1;
                let mut pick: Option<usize> = None;
                let mut pick_age = u64::MAX;
                let mut si = 0usize;
                while si < 32 {
                    let sv = svcs[si];
                    let chan = if sv.kind == SVC_IC {
                        Some(0usize)
                    } else if sv.kind == SVC_MMU_RD {
                        Some(1usize)
                    } else if (sv.kind == SVC_IPF || sv.kind == SVC_DPF)
                        && sv.dest == PF_DEST_ICACHE
                    {
                        Some(2usize)
                    } else {
                        None
                    };
                    if !tried_emit[si]
                        && sv.valid
                        && sv.done
                        && sv.fault == 0
                        && chan.is_some()
                        && !claimed_chan[chan.unwrap_or(0)]
                        && cyc.wrapping_sub(sv.accept_cycle) as usize
                            >= PL2_AGE_LIMIT
                        && !self.snoop_blocked(
                            &snoops,
                            pure::line_addr_of(sv.paddr),
                        )
                        && sv.accept_cycle < pick_age
                    {
                        pick = Some(si);
                        pick_age = sv.accept_cycle;
                    }
                    si += 1;
                }
                let si = match pick {
                    Some(v) => v,
                    None => break,
                };
                tried_emit[si] = true;
                let sv = svcs[si];
                let chan = if sv.kind == SVC_IC {
                    0usize
                } else if sv.kind == SVC_MMU_RD {
                    1usize
                } else {
                    2usize
                };
                claimed_chan[chan] = true;
                let sectors = if sv.kind == SVC_MMU_RD {
                    pure::sched_span_sectors(pure::byte_offset(sv.paddr), 8)
                } else {
                    0xF
                };
                let _ = self.sched_fresh_claim(
                    &mut sched,
                    pure::line_addr_of(sv.paddr),
                    sectors,
                );
            }
        }

        // Aged refill push (rank 2 after AgeLimit waiting):
        // the oldest ready push claims its fresh-at-send
        // tag/data grant before ordinary intake, so a demand
        // stream naming the same RAMs cannot starve the
        // push send below (spec 2.2). The send claim then
        // coalesces with this same-line grant.
        {
            let mut best_push: Option<usize> = None;
            let mut best_enq = 0u64;
            let mut pk = 0;
            while pk < PUSH_DEPTH {
                if push_q[pk].valid
                    && push_q[pk].data_ready
                    && !self.snoop_blocked(&snoops, push_q[pk].line_addr)
                    && (best_push.is_none() || push_q[pk].enq_cycle < best_enq)
                {
                    best_push = Some(pk);
                    best_enq = push_q[pk].enq_cycle;
                }
                pk += 1;
            }
            if let Some(bp) = best_push {
                if cyc.wrapping_sub(push_q[bp].enq_cycle) as usize >= PL2_AGE_LIMIT {
                    let _ = self.sched_fresh_claim(
                        &mut sched,
                        push_q[bp].line_addr,
                        0xF,
                    );
                }
            }
        }

        // =================================================================
        // PHASE 0: SPECULATIVE LOOKUP (spec 1.1/3.1/3.2)
        // =================================================================
        // Revoke, retry grant, C3 resolution, C1 capture, first
        // grant. Before keep a capture causes no data read,
        // replacement change, predictor training, reservation or
        // memory request: this phase only compares tags, reads
        // the predictor and moves control records. A same-line
        // maintenance invalidation or any live snoop slot for
        // the line (external, victim or maintenance withdrawal)
        // revokes the provisional match (spec 5.4).
        {
            // Rank-3 work this cycle (confirmed demand, drain,
            // maintenance, instruction, MMU) blocks a rank-4
            // speculative grant at the contested tag subbank
            // (spec 2.2: one operation per subbank RAM, so a
            // different row of the same RAM still conflicts).
            // Prefetch and predictor update (rank 5) never block.
            let mut rank3_sets = [0usize; 40];
            let mut rank3_count = 0usize;
            let mut li0 = 0;
            while li0 < N_RD {
                if let Some(r) = work_loads[li0] {
                    if r.memory_type == MEM_TYPE_CACHEABLE && rank3_count < 40 {
                        rank3_sets[rank3_count] = pure::sched_tag_ram_geom(pure::extract_index(r.phys_addr, NUM_SETS), NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS);
                        rank3_count += 1;
                    }
                }
                li0 += 1;
            }
            let mut ki0 = 0;
            while ki0 < PL2_KEEP_DEPTH {
                if keeps[ki0].valid && rank3_count < 40 {
                    rank3_sets[rank3_count] = pure::sched_tag_ram_geom(pure::extract_index(keeps[ki0].req.phys_addr, NUM_SETS), NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS);
                    rank3_count += 1;
                }
                ki0 += 1;
            }
            if let Some(st) = work_store {
                if st.memory_type == MEM_TYPE_CACHEABLE && rank3_count < 40 {
                    rank3_sets[rank3_count] = pure::sched_tag_ram_geom(pure::extract_index(st.phys_addr, NUM_SETS), NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS);
                    rank3_count += 1;
                }
            }
            if let Some(cmd) = work_ctrl {
                if rank3_count < 40 {
                    rank3_sets[rank3_count] = pure::sched_tag_ram_geom(pure::extract_index(cmd.line_addr, NUM_SETS), NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS);
                    rank3_count += 1;
                }
            }
            {
                let mut svi = 0usize;
                while svi < 32 {
                    if svcs[svi].valid
                        && !svcs[svi].done
                        && (svcs[svi].kind == SVC_IC || svcs[svi].kind == SVC_MMU_RD)
                        && rank3_count < 40
                    {
                        rank3_sets[rank3_count] = pure::sched_tag_ram_geom(
                            pure::extract_index(svcs[svi].paddr, NUM_SETS),
                            NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS,
                        );
                        rank3_count += 1;
                    }
                    svi += 1;
                }
                let mut adi = 0usize;
                while adi < 2 {
                    if ads[adi].valid && !ads[adi].done && rank3_count < 40 {
                        rank3_sets[rank3_count] = pure::sched_tag_ram_geom(
                            pure::extract_index(ads[adi].paddr, NUM_SETS),
                            NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS,
                        );
                        rank3_count += 1;
                    }
                    adi += 1;
                }
            }
            // Revoke provisional matches for invalidated lines.
            let mut revoke_lines = [0u64; 2];
            let mut revoke_count = 0usize;
            if let Some(st) = work_store {
                if st.cbo_type == CBO_INVAL || st.cbo_type == CBO_INVAL_DESTRUCTIVE || st.cbo_type == CBO_FLUSH {
                    revoke_lines[revoke_count] = pure::line_addr_of(st.phys_addr);
                    revoke_count += 1;
                }
            }
            if let Some(cmd) = work_ctrl {
                if cmd.op == CBO_INVAL || cmd.op == CBO_INVAL_DESTRUCTIVE || cmd.op == CBO_FLUSH {
                    revoke_lines[revoke_count] = pure::line_addr_of(cmd.line_addr);
                    revoke_count += 1;
                }
            }
            let mut l = 0;
            while l < N_RD {
                let mut d = 0;
                while d < PL2_SPEC_CAP_DEPTH {
                    if spec_caps[l][d].valid {
                        let la = pure::line_addr_of(spec_caps[l][d].phys_addr);
                        // Snoop order point (spec 5.4): any live
                        // snoop slot for the line -- external
                        // (including one accepted this cycle,
                        // above), victim or maintenance
                        // withdrawal -- revokes the provisional
                        // match exactly as a maintenance
                        // invalidation does. Keep then rechecks
                        // in confirmed service, held behind the
                        // snoop by the intake block, so the
                        // departing copy cannot install, respond
                        // or resurrect.
                        let mut revoke = self.snoop_blocked(&snoops, la);
                        let mut ri = 0;
                        while ri < revoke_count {
                            if revoke_lines[ri] == la {
                                revoke = true;
                            }
                            ri += 1;
                        }
                        if revoke {
                            spec_caps[l][d].revoked = true;
                            spec_caps[l][d].live_result = false;
                            spec_caps[l][d].hit_way_valid = false;
                        }
                    }
                    d += 1;
                }
                l += 1;
            }
            // Grant passes: speculative retry (one per lane,
            // arbitrated for the C3 read) before new speculative
            // lookups within rank 4 (spec 2.2/3.1). Prefetch and
            // predictor update (rank 5) never block a grant.
            let mut pass = 0;
            while pass < 2 {
                let spec_start = sched_rr_spec;
                let mut lane_step = 0usize;
                while lane_step < N_RD {
                    // Rotating priority among equal-rank lanes
                    // (spec 2.2): start after the last winner.
                    let l = (spec_start + lane_step) % N_RD;
                    lane_step += 1;
                    let mut d = 0;
                    while d < PL2_SPEC_CAP_DEPTH {
                        let cap = spec_caps[l][d];
                        let due = cap.valid
                            && !cap.revoked
                            && ((pass == 0
                                && cap.grant == SPEC_GRANT_FAILED
                                && cap.accept_cycle.wrapping_add(2) == cyc)
                                || (pass == 1
                                    && cap.grant == SPEC_GRANT_UNTRIED
                                    && cap.accept_cycle.wrapping_add(1) == cyc));
                        if due {
                            let index = pure::extract_index(cap.phys_addr, NUM_SETS);
                            let ram = pure::sched_tag_ram_geom(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS);
                            let mut blocked = false;
                            let mut ci = 0;
                            while ci < rank3_count {
                                if rank3_sets[ci] == ram {
                                    blocked = true;
                                }
                                ci += 1;
                            }
                            // One operation per tag subbank: a
                            // rank-1 snoop claim or an earlier
                            // speculative grant on this RAM (any
                            // row, any line) blocks the grant.
                            if self.sched_tag_claimed(&sched, index) {
                                blocked = true;
                            }
                            if blocked {
                                spec_caps[l][d].grant = if pass == 0 {
                                    SPEC_GRANT_RETRY_FAILED
                                } else {
                                    SPEC_GRANT_FAILED
                                };
                            } else {
                                let la_g = pure::line_addr_of(cap.phys_addr);
                                if !self.sched_tag_claim(
                                    &mut sched, index, la_g, false,
                                ) {
                                    sched.onerw_violations =
                                        sched.onerw_violations.wrapping_add(1);
                                }
                                // Predictor read rides the grant;
                                // training loses to it (rank 5).
                                self.sched_pred_claim(&mut sched, index);
                                sched_rr_spec = (l + 1) % N_RD;
                                let la = pure::line_addr_of(cap.phys_addr);
                                let tg = pure::extract_tag(la, idx_bits);
                                let mut hit_way: Option<usize> = None;
                                let mut w = 0;
                                while w < ASSOC {
                                    if self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] && self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] == tg
                                    {
                                        hit_way = Some(w);
                                        break;
                                    }
                                    w += 1;
                                }
                                let row = pure::pred_index(la, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS, TAG_ROWS);
                                let pred = pure::pred_predict_packed(self.state_pred[pure::cluster_of(row, NUM_CLUSTERS)][pure::bank_of(row, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(row, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(row, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)]);
                                spec_caps[l][d].grant = if pass == 0 {
                                    SPEC_GRANT_RETRY_GRANTED
                                } else {
                                    SPEC_GRANT_GRANTED
                                };
                                spec_caps[l][d].live_result = true;
                                spec_caps[l][d].hit_way_valid = hit_way.is_some();
                                spec_caps[l][d].hit_way = match hit_way {
                                    Some(w) => w,
                                    None => 0,
                                };
                                spec_caps[l][d].pred_way_valid = match pred {
                                    Some(pw) => pw < ASSOC,
                                    None => false,
                                };
                                spec_caps[l][d].pred_way = match pred {
                                    Some(pw) => pw,
                                    None => 0,
                                };
                            }
                        }
                        d += 1;
                    }
                }
                pass += 1;
            }
            // C3 resolutions: keep converts to confirmed service,
            // cancel discards with no result or side effect.
            for res in self.pending_spec_resolve.drain() {
                if res.lane < N_RD {
                    let mut d = 0;
                    while d < PL2_SPEC_CAP_DEPTH {
                        let cap = spec_caps[res.lane][d];
                        if cap.valid && cap.generation == res.generation {
                            // The resolve repeats the offer order;
                            // a mismatch is not this capture's
                            // demand and cancels like a cancel.
                            if res.keep && cap.order == res.order {
                                // A late result checks identity and
                                // current state before any effect:
                                // a hit way replaced or invalidated
                                // since the grant is not live.
                                let mut live = cap.live_result && !cap.revoked;
                                if live && cap.hit_way_valid {
                                    let index = pure::extract_index(cap.phys_addr, NUM_SETS);
                                    let tg = pure::extract_tag(
                                        pure::line_addr_of(cap.phys_addr),
                                        idx_bits,
                                    );
                                    if cap.hit_way >= ASSOC
                                        || !self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][cap.hit_way]
                                        || self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][cap.hit_way] != tg
                                    {
                                        live = false;
                                    }
                                }
                                let pred_correct = live
                                    && cap.pred_way_valid
                                    && cap.hit_way_valid
                                    && cap.pred_way == cap.hit_way;
                                let base_cycle = if pred_correct {
                                    cap.accept_cycle
                                } else if live {
                                    cap.accept_cycle.wrapping_add(1)
                                } else {
                                    cyc
                                };
                                let mut free_k: Option<usize> = None;
                                let mut k = 0;
                                while k < PL2_KEEP_DEPTH {
                                    if !keeps[k].valid {
                                        free_k = Some(k);
                                        break;
                                    }
                                    k += 1;
                                }
                                let at =
                                    free_k.expect("PL2: keep without reserved confirmed capacity");
                                keeps[at] = KeepEntry {
                                    valid: true,
                                    lane: res.lane,
                                    tid: res.tid,
                                    base_cycle,
                                    pred_correct,
                                    req: L1DPL2LoadReq { space: pure::key_space(res.phys_addr), tid: res.tid, order: res.order,
                                        phys_addr: res.phys_addr,
                                        size: res.size,
                                        idx: res.idx,
                                        is_frag1: res.is_frag1,
                                        memory_type: MEM_TYPE_CACHEABLE,
                                        want_refill: res.want_refill,
                                        cflow_hint: res.cflow_hint,
                                        bank_map: res.bank_map,
                                        use_bank_map: res.use_bank_map,
                                        excl: false,
                                    },
                                };
                            }
                            spec_caps[res.lane][d] = SPEC_CAPTURE_EMPTY;
                            break;
                        }
                        d += 1;
                    }
                }
            }
            // C1 captures promised by the capture bit.
            for offer in self.pending_spec_offer.drain() {
                if offer.lane < N_RD {
                    let mut d = 0;
                    while d < PL2_SPEC_CAP_DEPTH {
                        if !spec_caps[offer.lane][d].valid {
                            spec_caps[offer.lane][d] = SpecCapture {
                                valid: true,
                                generation: offer.generation,
                                accept_cycle: cyc,
                                tid: offer.tid,
                                order: offer.order,
                                phys_addr: offer.phys_addr,
                                size: offer.size,
                                idx: offer.idx,
                                is_frag1: offer.is_frag1,
                                cflow_hint: offer.cflow_hint,
                                bank_map: offer.bank_map,
                                use_bank_map: offer.use_bank_map,
                                want_refill: offer.want_refill,
                                grant: SPEC_GRANT_UNTRIED,
                                live_result: false,
                                hit_way_valid: false,
                                hit_way: 0,
                                pred_way_valid: false,
                                pred_way: 0,
                                // An offer naming a line behind
                                // a live snoop slot captures
                                // already revoked: no grant reads
                                // the departing copy, and keep
                                // rechecks behind the order point.
                                revoked: self
                                    .snoop_blocked(&snoops, pure::line_addr_of(offer.phys_addr)),
                            };
                            break;
                        }
                        d += 1;
                    }
                }
            }
        }

        // =================================================================
        // PHASE 1: INTAKE (store channel, load channel, cache_ctrl_cmd)
        // =================================================================

        // 1a. Store channel. A drain (masked form) always
        // progresses so a prerequisite drain reaches protected
        // storage before the snoop acknowledgment (spec 5.4);
        // ordered stores and maintenance for a snoop key hold.
        // FLUSH/INVAL first withdraws L1 copies (spec 3.8).
        if let Some(st0) = work_store {
            if st0.memory_type == MEM_TYPE_CACHEABLE
                && st0.line_mask == 0
                && (st0.cbo_type == CBO_FLUSH || st0.cbo_type == CBO_INVAL || st0.cbo_type == CBO_INVAL_DESTRUCTIVE)
            {
                let la0 = pure::line_addr_of(st0.phys_addr);
                if !self.snoop_blocked(&snoops, la0) {
                    let index0 = pure::extract_index(la0, NUM_SETS);
                    let tg0 = pure::extract_tag(la0, idx_bits);
                    let mut w0 = 0;
                    while w0 < ASSOC {
                        if self.state_valid[pure::cluster_of(index0, NUM_CLUSTERS)][pure::bank_of(index0, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index0, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index0, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w0] && self.state_tag[pure::cluster_of(index0, NUM_CLUSTERS)][pure::bank_of(index0, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index0, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index0, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w0] == tg0 {
                            let pi = self.state_pres_i[pure::cluster_of(index0, NUM_CLUSTERS)][pure::bank_of(index0, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index0, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index0, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w0];
                            let pd = self.state_pres_d[pure::cluster_of(index0, NUM_CLUSTERS)][pure::bank_of(index0, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index0, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index0, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w0];
                            if pi || pd {
                                self.alloc_internal_snoop(
                                    &mut snoops,
                                    &mut next_snoop_id_alloc,
                                    &mut next_snoop_seq,
                                    SNOOP_KIND_MAINT,
                                    la0,
                                    pi,
                                    pd,
                                );
                            }
                            break;
                        }
                        w0 += 1;
                    }
                }
            }
        }
        // Store array grant (spec 2.2): a cacheable store is a
        // write and needs its tag subbank plus the way/sector
        // data RAMs it will merge or capture. A rank-1 snoop
        // claim or an older hit data stage on the same RAM
        // holds the store one cycle; the drain still reaches
        // protected storage before any snoop acknowledgment
        // for its own line, whose claim it shares.
        let mut store_sched_index = 0usize;
        let mut store_sched_line = 0u64;
        let mut store_sched_way: Option<usize> = None;
        let mut store_sched_sectors = 0usize;
        let mut store_sched_hold = false;
        let mut store_sched_cacheable = false;
        if let Some(st0) = work_store {
            if st0.memory_type == MEM_TYPE_CACHEABLE {
                store_sched_cacheable = true;
                store_sched_line = pure::line_addr_of(st0.phys_addr);
                store_sched_index = pure::extract_index(store_sched_line, NUM_SETS);
                let tg0 = pure::extract_tag(store_sched_line, idx_bits);
                store_sched_way = self.sched_resident_way(store_sched_index, tg0);
                store_sched_sectors = if st0.line_mask != 0 {
                    pure::sched_sector_mask(st0.line_mask)
                } else if st0.cbo_type == CBO_CLEAN
                    || st0.cbo_type == CBO_FLUSH
                    || st0.cbo_type == CBO_INVAL
                    || st0.cbo_type == CBO_INVAL_DESTRUCTIVE
                {
                    0xF
                } else {
                    pure::sched_span_sectors(
                        pure::byte_offset(st0.phys_addr),
                        st0.size as usize,
                    )
                };
                let tag_ok = self.sched_tag_peek(
                    &sched, store_sched_index, store_sched_line, true,
                );
                let data_ok = match store_sched_way {
                    Some(wy) => self.sched_data_peek(
                        &sched,
                        store_sched_index,
                        wy,
                        store_sched_sectors,
                        store_sched_line,
                        true,
                    ),
                    None => true,
                };
                // Drain is a service class (spec 2.2): the
                // write-capable service port of its cluster
                // gates it like every other service class,
                // not only counts its occupancy afterwards.
                // Aged maintenance/service reservations taken
                // before intake are already in the ledger, so
                // a rank-2 reservation defers the drain. An
                // aged drain spends its own rank-2 port
                // reservation (taken before aged service/A-D
                // in the stated order); an aged maintenance
                // write port ahead of it still defers it one
                // bounded cycle instead of the port being
                // double-booked.
                let svc_ok = store_aged_svc_claimed
                    || self.sched_svc_peek(
                        &sched,
                        pure::sched_cluster_geom(
                            store_sched_index,
                            NUM_CLUSTERS,
                        ),
                        true,
                    );
                let tag_ok = tag_ok || store_aged_granted;
                let data_ok = data_ok
                    || (store_aged_granted && store_aged_data_ok);
                store_sched_hold = !(tag_ok && data_ok && svc_ok);
                if store_sched_hold {
                    sched.tag_conflicts = sched.tag_conflicts.wrapping_add(1);
                    if tag_ok && data_ok && !svc_ok {
                        sched.svc_deferrals =
                            sched.svc_deferrals.wrapping_add(1);
                    }
                    if sched_store_losses < 255 {
                        sched_store_losses =
                            sched_store_losses.wrapping_add(1);
                    }
                }
            }
        }
        let store_snoop_hold = match work_store {
            Some(st0) => {
                st0.memory_type == MEM_TYPE_CACHEABLE
                    && st0.line_mask == 0
                    && self.snoop_blocked(&snoops, pure::line_addr_of(st0.phys_addr))
            }
            None => false,
        };
        if let Some(st_in) = if store_snoop_hold || store_sched_hold {
            None
        } else {
            work_store
        } {
            // Zero-mask cacheable ordered store (scalar NONE / CBO.ZERO):
            // rewrite to the masked form the drain path already applies,
            // plus a store response. A zero-size store completes with no
            // transfer; an illegal shape (crossing, >8B scalar, unknown
            // CBO) faults before any side effect. Neither may wedge the
            // store channel by falling through unhandled.
            let mut st = st_in;
            let mut store_resp_needed = false;
            let mut store_token_fault: Option<u16> = None;
            if st.line_mask == 0 && st.memory_type == MEM_TYPE_CACHEABLE {
                if st.cbo_type == CBO_ZERO {
                    // §3.8/L1D §3.6: ZERO supplies zero bytes for the
                    // selected span only. A full block selects the
                    // aligned line; a partial span masks exactly that
                    // span, so bytes outside it survive. A zero-size
                    // ZERO completes with no transfer; a span crossing
                    // the line faults before any side effect.
                    let off = pure::byte_offset(st.phys_addr);
                    if st.size == 0 {
                        store_token_fault = Some(0);
                    } else if off.wrapping_add(st.size as usize) > CACHE_BLK_SIZE {
                        store_token_fault = Some(1);
                    } else {
                        st.line_mask = pure::span_mask(off, st.size as usize);
                        st.line_data = CACHE_LINE_ZERO;
                        store_resp_needed = true;
                    }
                } else if st.cbo_type == CBO_NONE {
                    let off = pure::byte_offset(st.phys_addr);
                    if st.size == 0 {
                        store_token_fault = Some(0);
                    } else if st.size > 8 || off.wrapping_add(st.size as usize) > CACHE_BLK_SIZE {
                        store_token_fault = Some(1);
                    } else {
                        st.line_mask = pure::span_mask(off, st.size as usize);
                        st.line_data = pure::scalar_to_line_at(st.data, off, st.size as usize);
                        store_resp_needed = true;
                    }
                } else if st.cbo_type != CBO_INVAL
                    && st.cbo_type != CBO_INVAL_DESTRUCTIVE
                    && st.cbo_type != CBO_CLEAN
                    && st.cbo_type != CBO_FLUSH
                {
                    store_token_fault = Some(1);
                }
            }
            if let Some(tok_fault) = store_token_fault {
                let mut tk = tok_cursor % RESP_SLOTS;
                let mut scanned_tk = 0usize;
                while scanned_tk < RESP_SLOTS {
                    if !toks[tk].valid {
                        toks[tk] = RespToken {tid: st.tid, order: st.order,
                            valid: true,
                            kind: TOK_STORE,
                            idx: st.idx,
                            is_frag1: st.is_frag1,
                            cflow_hint: 0,
                            data: 0,
                            fault: tok_fault,
                            phys_addr: 0,
                            size: 0,
                            ready_cycle: cyc,
                            gate_wb: None,
                            gate_ok: false,
                            beat_data: DCACHE_BEAT_ZERO,
                            bank_map: DCACHE_BANK_MAP_EMPTY,
                            use_bank_map: false,
                            exok: false,
                            stage: TOK_STAGE_DONE,
                            stage_due: 0,
                            hit_index: 0,
                            hit_way: 0,
                            stage_line: CACHE_LINE_ZERO,
                            merge_mask: 0,
                            merge_data: CACHE_LINE_ZERO,
                            push_slot: None,
                            seq: 0,
                        };
                        toks[tk].seq = tok_seq;
                        tok_seq = tok_seq.wrapping_add(1);
                        self.ret_insert(&mut ret_store, &toks, tk);
                        tok_cursor = tk.wrapping_add(1) % RESP_SLOTS;
                        work_store = None;
                        break;
                    }
                    tk = tk.wrapping_add(1) % RESP_SLOTS;
                    scanned_tk += 1;
                }
            } else if st.line_mask != 0 {
                // ADR 0045 kind 1: fire-and-forget Sbuffer drain write.
                let la = pure::line_addr_of(st.phys_addr);
                let index = pure::extract_index(la, NUM_SETS);
                let tg = pure::extract_tag(la, idx_bits);
                let mut hit_way: Option<usize> = None;
                let mut w = 0;
                while w < ASSOC {
                    if self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] && self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] == tg {
                        hit_way = Some(w);
                        break;
                    }
                    w += 1;
                }
                // An ordered (zero-mask) store hit needs a reserved
                // response token before the merge side effect.
                let mut hit_tok: Option<usize> = None;
                if store_resp_needed {
                    let mut tk = tok_cursor % RESP_SLOTS;
                    let mut scanned_tk = 0usize;
                    while scanned_tk < RESP_SLOTS {
                        if !toks[tk].valid {
                            hit_tok = Some(tk);
                            break;
                        }
                        tk = tk.wrapping_add(1) % RESP_SLOTS;
                        scanned_tk += 1;
                    }
                }
                // Shared resident (spec 3.5/5.1): a local write
                // needs Unique first. Hold the store (no merge,
                // no token, no drop) behind a CleanUnique
                // upgrade request; the matching Unique grant
                // clears the shared bit and the held store then
                // merges exactly once. Effective state includes
                // a grant/update staged this tick. A snoop past
                // its order point holds the store in protected
                // storage without merging or requesting: the
                // snoop orders first (5.4) and the store
                // rechecks the retained state after it.
                let mut shared_hit = false;
                let mut dirty_hit = false;
                if let Some(hw) = hit_way {
                    shared_hit = self.state_shared[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][hw];
                    dirty_hit = self.state_dirty[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][hw];
                    let mut soi = 0;
                    while soi < shared_op_count {
                        let op = shared_ops[soi];
                        if op.index == index && op.way == hw && op.tag == tg {
                            shared_hit = op.shared;
                            if op.apply_dirty {
                                dirty_hit = op.dirty;
                            }
                        }
                        soi += 1;
                    }
                }
                let mut perm_sent_live = false;
                {
                    let mut ui = 0;
                    while ui < PL2_PERM_UPG_SLOTS {
                        if perm_upgs[ui].valid
                            && perm_upgs[ui].sent
                            && perm_upgs[ui].line_addr == la
                        {
                            perm_sent_live = true;
                        }
                        ui += 1;
                    }
                }
                if self.snoop_decided_blocked(&snoops, la) {
                    // Held behind the snoop order point; the
                    // drain is accepted into protected storage
                    // and excluded from the snoop data.
                } else if shared_hit {
                    let mut slot: Option<usize> = None;
                    let mut ui = 0;
                    while ui < PL2_PERM_UPG_SLOTS {
                        if perm_upgs[ui].valid && perm_upgs[ui].line_addr == la {
                            slot = Some(ui);
                            break;
                        }
                        if !perm_upgs[ui].valid && slot.is_none() {
                            slot = Some(ui);
                        }
                        ui += 1;
                    }
                    if let Some(ui) = slot {
                        if !perm_upgs[ui].valid {
                            perm_upgs[ui] = PermUpgSlot {
                                valid: true,
                                line_addr: la,
                                sent: false,
                                upgrade_id: next_perm_upg_id,
                                make_unique: false,
                            };
                            next_perm_upg_id = next_perm_upg_id.wrapping_add(1);
                            if next_perm_upg_id == 0 {
                                next_perm_upg_id = 1;
                            }
                        }
                        // Full overwrite of a Shared resident
                        // (spec 5.1): the held payload covers
                        // every byte, so the upgrade takes
                        // the MakeUnique form (unique without
                        // data) if it has not presented yet;
                        // a partial write keeps CleanUnique
                        // with its retained data source.
                        if !perm_upgs[ui].sent && st.line_mask == u64::MAX {
                            perm_upgs[ui].make_unique = true;
                        }
                        // Present no request while a snoop for
                        // the line is live: the snoop orders
                        // first and the presented resident
                        // state is the retained final state.
                        if !perm_upgs[ui].sent
                            && !self.snoop_blocked(&snoops, la)
                            && self.perm_upgrade_req.rdy()
                        {
                            self.perm_upgrade_req.call(PermUpgradeReq {
                                space: pure::key_space(la),
                                line_addr: pure::key_pa(la),
                                resident_state: if dirty_hit {
                                    CohState::SharedDirty
                                } else {
                                    CohState::SharedClean
                                },
                                upgrade_id: perm_upgs[ui].upgrade_id,
                                make_unique: perm_upgs[ui].make_unique,
                            });
                            perm_upgs[ui].sent = true;
                        }
                    }
                } else if let Some(hw) = hit_way {
                    let mut ui = 0;
                    while ui < PL2_PERM_UPG_SLOTS {
                        if perm_upgs[ui].valid
                            && !perm_upgs[ui].sent
                            && perm_upgs[ui].line_addr == la
                        {
                            perm_upgs[ui] = PERM_UPG_SLOT_EMPTY;
                        }
                        ui += 1;
                    }
                    if store_resp_needed && hit_tok.is_none() {
                        // Held for a later cycle; no merge, no drop.
                    } else {
                        let wseq = next_write_seq;
                        next_write_seq = next_write_seq.wrapping_add(1);
                        arr_merge = Some(ArrMergeOp {
                            index,
                            way: hw,
                            mask: st.line_mask,
                            data: st.line_data,
                            wseq,
                        });
                        // A5: staged consumers see the drained bytes.
                        self.patch_consumers(
                            la,
                            &st.line_data,
                            st.line_mask,
                            &mut toks,
                            &mut push_q,
                            &mut mshrs,
                            &mut svcs,
                        );
                        if self.state_pf_tag_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][hw] && pf_tag_clear_count < 4 {
                            self.pf_fb_enqueue(
                                &mut pf_fb,
                                self.state_pf_tag_ipf[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][hw],
                                self.state_pf_tag_src[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][hw],
                                PF_EV_USEFUL,
                            );
                            pf_tag_clears[pf_tag_clear_count] = SetWay { index, way: hw };
                            pf_tag_clear_count = pf_tag_clear_count.wrapping_add(1);
                        }
                        let mut pk = 0;
                        while pk < PUSH_DEPTH {
                            if push_q[pk].valid && push_q[pk].line_addr == la {
                                push_q[pk].line_data = pure::merge_masked(
                                    &push_q[pk].line_data,
                                    st.line_mask,
                                    &st.line_data,
                                );
                                push_q[pk].upd_cycle = cyc;
                            }
                            pk += 1;
                        }
                        if touch_count < 4 {
                            touches[touch_count] = SetWay { index, way: hw };
                            touch_count = touch_count.wrapping_add(1);
                        }
                        if let Some(tk) = hit_tok {
                            toks[tk] = RespToken {tid: st.tid, order: st.order,
                                valid: true,
                                kind: TOK_STORE,
                                idx: st.idx,
                                is_frag1: st.is_frag1,
                                cflow_hint: 0,
                                data: 0,
                                fault: 0,
                                phys_addr: 0,
                                size: 0,
                                ready_cycle: cyc,
                                gate_wb: None,
                                gate_ok: false,
                                beat_data: DCACHE_BEAT_ZERO,
                                bank_map: DCACHE_BANK_MAP_EMPTY,
                                use_bank_map: false,
                                exok: false,
                                stage: TOK_STAGE_DONE,
                                stage_due: 0,
                                hit_index: 0,
                                hit_way: 0,
                                stage_line: CACHE_LINE_ZERO,
                                merge_mask: 0,
                                merge_data: CACHE_LINE_ZERO,
                                push_slot: None,
                                seq: 0,
                            };
                            toks[tk].seq = tok_seq;
                            tok_seq = tok_seq.wrapping_add(1);
                            self.ret_insert(&mut ret_store, &toks, tk);
                            tok_cursor = tk.wrapping_add(1) % RESP_SLOTS;
                        }
                        work_store = None;
                    }
                } else if perm_sent_live {
                    // The copy was lost while its CleanUnique
                    // is still presented: reacquisition waits
                    // for the matching grant to retire the
                    // slot (one acquisition per key, 5.1), then
                    // the held write misses and reacquires.
                } else {
                    // Miss: coalesce into ALLOCATED/MEM_ISSUED CLS_STORE MSHR or allocate.
                    // An unpresented slot for the lost copy is
                    // retired here; no grant is owed for it.
                    {
                        let mut ui = 0;
                        while ui < PL2_PERM_UPG_SLOTS {
                            if perm_upgs[ui].valid
                                && !perm_upgs[ui].sent
                                && perm_upgs[ui].line_addr == la
                            {
                                perm_upgs[ui] = PERM_UPG_SLOT_EMPTY;
                            }
                            ui += 1;
                        }
                    }
                    let dw = PL2Waiter {tid: st.tid, order: st.order, barrier: st.barrier,
                        idx: st.idx,
                        is_frag1: st.is_frag1,
                        cflow_hint: 0,
                        want_refill: false,
                        memory_type: MEM_TYPE_CACHEABLE,
                        is_load: false,
                        phys_addr: la,
                        size: CACHE_BLK_SIZE as u8,
                        line_data: st.line_data,
                        drain_mask: st.line_mask,
                        resp_issued: false,
                        accept_cycle: cyc,
                        bank_map: DCACHE_BANK_MAP_EMPTY,
                        use_bank_map: false,
                        excl: false,
                        resp_needed: store_resp_needed,
                    };
                    let mut attached = false;
                    let mut late_conflict = false;
                    let mut k = 0;
                    while k < NUM_MSHRS {
                        if mshrs[k].valid && mshrs[k].line_addr == la {
                            if mshrs[k].access_class == CLS_STORE
                                && (mshrs[k].phase == TXN_PHASE_SELECT
                                    || mshrs[k].phase == TXN_PHASE_READY
                                    || mshrs[k].phase == TXN_PHASE_ACTIVE)
                            {
                                // Replay of a waiter owner: no
                                // second waiter (spec 2.3).
                                let mut replay = false;
                                let mut wi = 0;
                                while wi < mshrs[k].num_waiters && wi < MAX_W {
                                    if pure::waiter_replay_store(&mshrs[k].waiters[wi], &dw) {
                                        replay = true;
                                    }
                                    wi += 1;
                                }
                                if replay {
                                    attached = true;
                                } else if mshrs[k].num_waiters < MAX_W {
                                    let nw = mshrs[k].num_waiters;
                                    mshrs[k].waiters[nw] = dw;
                                    mshrs[k].num_waiters = nw.wrapping_add(1);
                                    mshrs[k].wseq = next_write_seq;
                                    next_write_seq = next_write_seq.wrapping_add(1);
                                    attached = true;
                                } else {
                                    // Waiter-full: backpressure the held
                                    // store; never allocate a second
                                    // same-line MSHR.
                                    late_conflict = true;
                                }
                            } else {
                                // Incompatible (stronger
                                // permission or settling entry):
                                // retain the held store and
                                // recheck; never a second
                                // same-line entry (spec 3.3).
                                late_conflict = true;
                                if mshrs[k].access_class == CLS_LOAD {
                                    if mshrs[k].pf_kind != 0 {
                                        // Confirmed demand promotes
                                        // the hint before the next
                                        // fill arbitration (3.3).
                                        mshrs[k].pf_promoted = true;
                                    }
                                    // Suppress stale pre-store refill push from the older load MSHR
                                    // so it cannot overwrite the drained store bytes in L1D.
                                    mshrs[k].push_needed = false;
                                    mshrs[k].push_done = true;
                                    let mut pk = 0;
                                    while pk < PUSH_DEPTH {
                                        if push_q[pk].valid && push_q[pk].line_addr == la {
                                            push_q[pk] = PUSH_ENTRY_EMPTY;
                                        }
                                        pk += 1;
                                    }
                                }
                            }
                            break;
                        }
                        k += 1;
                    }
                    if !attached && !late_conflict {
                        // Write-reserve admission (spec 2.3):
                        // a write never consumes DemandReserve;
                        // refused, the held store rechecks.
                        let mut free_k: Option<usize> = None;
                        let mut free_n = 0usize;
                        let mut demand_occ = 0usize;
                        let mut write_occ = 0usize;
                        let mut j = 0;
                        while j < NUM_MSHRS {
                            if !mshrs[j].valid {
                                free_n = free_n.wrapping_add(1);
                                if free_k.is_none() {
                                    free_k = Some(j);
                                }
                            } else if mshrs[j].access_class == CLS_STORE {
                                write_occ = write_occ.wrapping_add(1);
                            } else if mshrs[j].pf_kind == 0 || mshrs[j].pf_promoted {
                                demand_occ = demand_occ.wrapping_add(1);
                            }
                            j += 1;
                        }
                        if !pure::alloc_admitted(
                            ALLOC_WRITE,
                            free_n,
                            demand_occ,
                            write_occ,
                            NUM_MSHRS,
                        ) {
                            free_k = None;
                        }
                        if let Some(fk) = free_k {
                            let mut e = pure::mshr_entry_empty::<MAX_W>();
                            e.valid = true;
                            e.line_addr = la;
                            e.index = index;
                            e.tag = tg;
                            e.access_class = CLS_STORE;
                            e.wseq = next_write_seq;
                            next_write_seq = next_write_seq.wrapping_add(1);
                            e.num_waiters = 1;
                            e.waiters[0] = dw;
                            if st.line_mask == !0u64 && !self.chi_demand_wire {
                                // Legacy port: no permission
                                // form exists, so a full-line
                                // overwrite installs from the
                                // held payload alone. On the
                                // demand wire it first acquires
                                // Unique without data
                                // (MakeUnique, spec 5.1): the
                                // entry issues below and the
                                // returned state installs.
                                // FREE->SELECT->SETTLE in the
                                // allocation cycle: no fetch
                                // is issued, the install
                                // decision is already pending.
                                e.state = ST_FILL_DONE;
                                e.phase = TXN_PHASE_SETTLE;
                                e.fill_done_cycle = cyc;
                            } else {
                                e.state = ST_ALLOCATED;
                                e.phase = TXN_PHASE_SELECT;
                            }
                            mshrs[fk] = e;
                            attached = true;
                        }
                    }
                    if attached {
                        // Accepted drain bytes are the newest
                        // version for staged consumers even
                        // before the merge installs (A5).
                        self.patch_consumers(
                            la,
                            &st.line_data,
                            st.line_mask,
                            &mut toks,
                            &mut push_q,
                            &mut mshrs,
                            &mut svcs,
                        );
                        work_store = None;
                    }
                }
            } else if st.cbo_type == CBO_INVAL
                || st.cbo_type == CBO_INVAL_DESTRUCTIVE
                || st.cbo_type == CBO_CLEAN
                || st.cbo_type == CBO_FLUSH
            {
                // Kind 2: store-channel maintenance op.
                let la = pure::line_addr_of(st.phys_addr);
                if st.memory_type != MEM_TYPE_CACHEABLE {
                    // §6.1: maintenance on an NC/IO address is an
                    // unsupported shape; fault before any side effect
                    // instead of completing as a cacheable line op.
                    let mut tk = tok_cursor % RESP_SLOTS;
                    let mut scanned_tk = 0usize;
                    while scanned_tk < RESP_SLOTS {
                        if !toks[tk].valid {
                            toks[tk] = RespToken {tid: st.tid, order: st.order,
                                valid: true,
                                kind: TOK_STORE,
                                idx: st.idx,
                                is_frag1: st.is_frag1,
                                cflow_hint: 0,
                                data: 0,
                                fault: 1,
                                phys_addr: 0,
                                size: 0,
                                ready_cycle: cyc,
                                gate_wb: None,
                                gate_ok: false,

                                beat_data: DCACHE_BEAT_ZERO,

                                bank_map: DCACHE_BANK_MAP_EMPTY,

                                use_bank_map: false,

                                exok: false,
                                stage: TOK_STAGE_DONE,
                                stage_due: 0,
                                hit_index: 0,
                                hit_way: 0,
                                stage_line: CACHE_LINE_ZERO,
                                merge_mask: 0,
                                merge_data: CACHE_LINE_ZERO,
                                push_slot: None,
                                seq: 0,
                            };
                            toks[tk].seq = tok_seq;
                            tok_seq = tok_seq.wrapping_add(1);
                            self.ret_insert(&mut ret_store, &toks, tk);
                            tok_cursor = tk.wrapping_add(1) % RESP_SLOTS;
                            work_store = None;
                            break;
                        }
                        tk = tk.wrapping_add(1) % RESP_SLOTS;
                        scanned_tk += 1;
                    }
                } else {
                    let index = pure::extract_index(la, NUM_SETS);
                    let tg = pure::extract_tag(la, idx_bits);
                    let mut way_opt: Option<usize> = None;
                    let mut w = 0;
                    while w < ASSOC {
                        if self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] && self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] == tg {
                            way_opt = Some(w);
                            break;
                        }
                        w += 1;
                    }
                    let is_destructive = st.cbo_type == CBO_INVAL_DESTRUCTIVE;
                    let is_inval = st.cbo_type == CBO_INVAL || is_destructive;
                    let is_flush = st.cbo_type == CBO_FLUSH;
                    let is_clean = st.cbo_type == CBO_CLEAN;
                    // §3.8: INVAL discards dirty bytes only with
                    // explicit destructive permission. Plain
                    // INVAL carries none, so a dirty INVAL takes
                    // flush semantics: write back first, ack gated on
                    // writeback completion like CLEAN/FLUSH. A
                    // destructive INVAL discards the dirty copy
                    // with no copyback and issues MakeInvalid.
                    let need_wb = match way_opt {
                        Some(wy) => {
                            self.state_dirty[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy] && (is_clean || is_flush || is_inval) && !is_destructive
                        }
                        None => false,
                    };
                    // §3.8/5.1: an absent or clean private copy
                    // does not suppress the external maintenance
                    // request. On the demand wire every
                    // maintenance command owns one record: a
                    // dirty resident copybacks first and the
                    // CMO follows from the same record; a
                    // clean/absent line issues the CMO
                    // directly. The legacy port has no CMO
                    // form, so only a dirty copyback records.
                    let need_rec = need_wb || self.chi_demand_wire;
                    let mut wb_slot: Option<usize> = None;
                    if need_rec {
                        let mut wi = 0;
                        while wi < NUM_WB {
                            if !wbs[wi].valid {
                                wb_slot = Some(wi);
                                break;
                            }
                            wi += 1;
                        }
                    }
                    // Serialize with same-line fills/installs and older
                    // dirty writebacks: acking now could precede a fill
                    // that restores the line or dirty bytes not yet in
                    // memory. Hold the command; both hazards progress
                    // without the store channel.
                    let mut maint_hazard = false;
                    let mut hk = 0;
                    while hk < NUM_MSHRS {
                        if mshrs[hk].valid && mshrs[hk].line_addr == la {
                            maint_hazard = true;
                            break;
                        }
                        hk += 1;
                    }
                    let mut hw2 = 0;
                    while hw2 < NUM_WB {
                        if wbs[hw2].valid && wbs[hw2].line_addr == la {
                            maint_hazard = true;
                            break;
                        }
                        hw2 += 1;
                    }
                    // Reserve the response token before any side effect;
                    // otherwise a token-full retry would re-execute on the
                    // already-cleared line and ack ungated.
                    let mut maint_tok: Option<usize> = None;
                    let mut mtk = tok_cursor % RESP_SLOTS;
                    let mut scanned_mtk = 0usize;
                    while scanned_mtk < RESP_SLOTS {
                        if !toks[mtk].valid {
                            maint_tok = Some(mtk);
                            break;
                        }
                        mtk = mtk.wrapping_add(1) % RESP_SLOTS;
                        scanned_mtk += 1;
                    }
                    if !maint_hazard && maint_tok.is_some() && (!need_rec || wb_slot.is_some()) {
                        // Maintenance supersedes a joined
                        // returned-state report for the line:
                        // FLUSH/INVAL retire it, CLEAN
                        // discharges only its dirty bit.
                        {
                            let mut ji = 0;
                            while ji < PL2_PERM_JOIN_SLOTS {
                                if let Some(joined) = perm_join[ji] {
                                    if pure::line_addr_of(joined.line_addr) == la {
                                        if is_inval || is_flush {
                                            perm_join[ji] = None;
                                        } else if is_clean {
                                            perm_join[ji] = Some(PermUpdate {
                                                space: pure::key_space(la),
                                                line_addr: la,
                                                state: match joined.state {
                                                    CohState::SharedDirty => CohState::SharedClean,
                                                    CohState::UniqueDirty => CohState::UniqueClean,
                                                    other => other,
                                                },
                                            });
                                        }
                                    }
                                }
                                ji += 1;
                            }
                        }
                        if is_inval || is_flush {
                            if suppressed_count < 2 {
                                suppressed_lines[suppressed_count] = la;
                                suppressed_count = suppressed_count.wrapping_add(1);
                            }
                            if let Some(wy) = way_opt {
                                if valid_clear_count < 4 {
                                    valid_clears[valid_clear_count] = SetWay { index, way: wy };
                                    valid_clear_count = valid_clear_count.wrapping_add(1);
                                }
                            }
                        }
                        if is_inval || is_flush {
                            if let Some(wy) = way_opt {
                                if self.state_pf_tag_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy] && pf_tag_clear_count < 4 {
                                    self.pf_fb_enqueue(
                                        &mut pf_fb,
                                        self.state_pf_tag_ipf[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy],
                                        self.state_pf_tag_src[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy],
                                        PF_EV_UNUSED,
                                    );
                                    pf_tag_clears[pf_tag_clear_count] = SetWay { index, way: wy };
                                    pf_tag_clear_count = pf_tag_clear_count.wrapping_add(1);
                                }
                            }
                        }
                        if let Some(ws) = wb_slot {
                            // The clean/copyback owns this
                            // snapshot and its dirty generation
                            // before issue (spec 3.3). A direct
                            // CMO record owns no data snapshot.
                            let wy = match way_opt {
                                Some(wy) => wy,
                                None => 0,
                            };
                            if need_wb {
                                let mut se = 0usize;
                                while se < PL2_NUM_SECTORS {
                                    sector_rd_en[se] = sector_rd_en[se].wrapping_add(1);
                                    se += 1;
                                }
                            }
                            wbs[ws] = WbEntry {
                                valid: true,
                                line_addr: la,
                                line_data: if need_wb {
                                    pure::assemble_sectors(&self.state_data[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::set_in_bank_of(index, NUM_CLUSTERS, NUM_BANKS)][wy], PL2_SECTOR_MASK_ALL)
                                } else {
                                    CACHE_LINE_ZERO
                                },
                                mem_id: 0,
                                issued: false,
                                wseq: if way_opt.is_some() {
                                    self.state_line_wseq[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy]
                                } else {
                                    0
                                },
                                retain: is_clean,
                                dirty_generation: if way_opt.is_some() {
                                    self.state_dirty_gen[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy]
                                } else {
                                    0
                                },
                                loc_index: index,
                                loc_way: wy,
                                permission: if way_opt.is_some() {
                                    pure::coh_state_of(
                                        self.state_shared[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy],
                                        self.state_dirty[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy],
                                    )
                                } else {
                                    CohState::Invalid
                                },
                                release_phase: VICTIM_RELEASE_CAPTURED,
                                copyback_id: next_copyback_seq,
                                resv_generation: 0,
                                resv_valid: false,
                                chi_op: if need_wb {
                                    if is_clean {
                                        ChiReqOp::WriteCleanFull
                                    } else {
                                        ChiReqOp::WriteBackFull
                                    }
                                } else {
                                    pure::maint_chi_op(st.cbo_type)
                                },
                                cmo_after: if need_wb && self.chi_demand_wire {
                                    st.cbo_type
                                } else {
                                    0
                                },
                            };
                            next_copyback_seq = next_copyback_seq.wrapping_add(1);
                            if need_wb && dirty_clear_count < 4 {
                                dirty_clears[dirty_clear_count] = SetWay { index, way: wy };
                                dirty_clear_count = dirty_clear_count.wrapping_add(1);
                            }
                        }
                        if let Some(tk) = maint_tok {
                            toks[tk] = RespToken {tid: st.tid, order: st.order,
                                valid: true,
                                kind: TOK_STORE,
                                idx: st.idx,
                                is_frag1: st.is_frag1,
                                cflow_hint: 0,
                                data: 0,
                                fault: 0,
                                phys_addr: 0,
                                size: 0,
                                ready_cycle: cyc,
                                gate_wb: wb_slot,
                                gate_ok: false,
                                beat_data: DCACHE_BEAT_ZERO,
                                bank_map: DCACHE_BANK_MAP_EMPTY,
                                use_bank_map: false,
                                exok: false,
                                stage: TOK_STAGE_DONE,
                                stage_due: 0,
                                hit_index: 0,
                                hit_way: 0,
                                stage_line: CACHE_LINE_ZERO,
                                merge_mask: 0,
                                merge_data: CACHE_LINE_ZERO,
                                push_slot: None,
                                seq: 0,
                            };
                            toks[tk].seq = tok_seq;
                            tok_seq = tok_seq.wrapping_add(1);
                            self.ret_insert(&mut ret_store, &toks, tk);
                            tok_cursor = tk.wrapping_add(1) % RESP_SLOTS;
                            work_store = None;
                        }
                    }
                }
            } else if st.cbo_type != CBO_NONE && st.cbo_type != CBO_ZERO {
                // Unknown CBO on the NC path: unsupported shape,
                // fault before issue (§6.1), never a data store.
                // (Cacheable unknown CBO faults in the rewrite above;
                // INVAL/CLEAN/FLUSH took the maintenance branch.)
                let mut tk = tok_cursor % RESP_SLOTS;
                let mut scanned_tk = 0usize;
                while scanned_tk < RESP_SLOTS {
                    if !toks[tk].valid {
                        toks[tk] = RespToken {tid: st.tid, order: st.order,
                            valid: true,
                            kind: TOK_STORE,
                            idx: st.idx,
                            is_frag1: st.is_frag1,
                            cflow_hint: 0,
                            data: 0,
                            fault: 1,
                            phys_addr: 0,
                            size: 0,
                            ready_cycle: cyc,
                            gate_wb: None,
                            gate_ok: false,
                            beat_data: DCACHE_BEAT_ZERO,
                            bank_map: DCACHE_BANK_MAP_EMPTY,
                            use_bank_map: false,
                            exok: false,
                            stage: TOK_STAGE_DONE,
                            stage_due: 0,
                            hit_index: 0,
                            hit_way: 0,
                            stage_line: CACHE_LINE_ZERO,
                            merge_mask: 0,
                            merge_data: CACHE_LINE_ZERO,
                            push_slot: None,
                            seq: 0,
                        };
                        toks[tk].seq = tok_seq;
                        tok_seq = tok_seq.wrapping_add(1);
                        self.ret_insert(&mut ret_store, &toks, tk);
                        tok_cursor = tk.wrapping_add(1) % RESP_SLOTS;
                        work_store = None;
                        break;
                    }
                    tk = tk.wrapping_add(1) % RESP_SLOTS;
                    scanned_tk += 1;
                }
            } else if st.memory_type != MEM_TYPE_CACHEABLE {
                // Kind 3: NC/IO store one-shot (§6). Exact shape is
                // decided before issue: invalid class, a device span
                // crossing a line, or a scattered device/exclusive
                // beat faults with no transfer; a gap-free bank-map
                // beat issues as its span; a scattered normal-NC beat
                // sequences exact byte stores. Admission reserves an
                // NC slot and an endpoint record together (§6.2).
                let beat_info = if st.use_bank_map {
                    pure::nc_beat_info(&st.bank_map)
                } else {
                    0
                };
                let beat_count = beat_info & 0xFF;
                let beat_contig = (beat_info >> 24) & 1 != 0;
                let beat_bad = (beat_info >> 25) & 1 != 0;
                let mut nc_seq = false;
                let mut nc_done = false;
                let mut nc_fault = false;
                if !pure::mem_type_valid(st.memory_type) {
                    nc_done = true;
                    nc_fault = true;
                } else if st.use_bank_map && st.cbo_type == CBO_NONE {
                    if beat_bad {
                        nc_done = true;
                        nc_fault = true;
                    } else if beat_count == 0 {
                        nc_done = true;
                    } else if !beat_contig {
                        if st.memory_type == MT_NORMAL_NC && !st.excl {
                            nc_seq = true;
                        } else {
                            nc_done = true;
                            nc_fault = true;
                        }
                    }
                } else if st.size == 0 {
                    nc_done = true;
                } else if st.size > 8 && st.cbo_type == CBO_NONE {
                    nc_done = true;
                    nc_fault = true;
                } else if st.cbo_type == CBO_ZERO && (st.size as usize) > CACHE_BLK_SIZE {
                    nc_done = true;
                    nc_fault = true;
                } else if pure::mem_type_device(st.memory_type)
                    && pure::byte_offset(st.phys_addr).wrapping_add(st.size as usize)
                        > CACHE_BLK_SIZE
                {
                    // One legal exact device transaction (§6.1); the
                    // LSQ rejects illegal device spans, PL2 faults a
                    // crossing span before any side effect.
                    nc_done = true;
                    nc_fault = true;
                }
                // Endpoint classification (§§6.1/6.2) over the
                // exact logical span: a bank-map beat spans its
                // present bytes, a scalar/CBO.ZERO its size. An
                // unsupported target/shape joins the existing
                // fault form (slot completes with an error, no
                // issue); an already-decided shape keeps the
                // fallback key.
                let (cls_addr, cls_size) = if st.use_bank_map && st.cbo_type == CBO_NONE {
                    let lo = ((beat_info >> 8) & 0xFF) as usize;
                    let hi = ((beat_info >> 16) & 0xFF) as usize;
                    if beat_count == 0 {
                        (st.phys_addr, 0)
                    } else {
                        (
                            pure::line_addr_of(st.phys_addr).wrapping_add(lo as u64),
                            hi.wrapping_sub(lo).wrapping_add(1),
                        )
                    }
                } else {
                    (st.phys_addr, st.size as usize)
                };
                let (ep_key, ep_order, ep_home, ep_home_valid, ep_max_width, ep_fault) = if nc_done
                {
                    (
                        pure::endpoint_key(st.phys_addr, st.memory_type),
                        pure::chi_order_of(st.memory_type),
                        0,
                        false,
                        0,
                        false,
                    )
                } else {
                    self.classify_nc(cls_addr, cls_size, st.memory_type, st.excl, nc_seq)
                };
                if ep_fault {
                    nc_done = true;
                    nc_fault = true;
                    nc_seq = false;
                }
                let mut free_ni: Option<usize> = None;
                let mut ni = 0;
                while ni < NUM_NC {
                    if !ncs[ni].valid {
                        free_ni = Some(ni);
                        break;
                    }
                    ni += 1;
                }
                if let Some(ni) = free_ni {
                    if self.ep_claim(&mut nc_eps, ep_key) {
                        let span_lo = if st.use_bank_map && st.cbo_type == CBO_NONE {
                            pure::line_addr_of(st.phys_addr)
                        } else {
                            st.phys_addr
                        };
                        let span_hi = if st.use_bank_map && st.cbo_type == CBO_NONE {
                            span_lo.wrapping_add(CACHE_BLK_SIZE as u64)
                        } else {
                            st.phys_addr.wrapping_add(st.size as u64)
                        };
                        ncs[ni] = NcSlot {tid: st.tid, order: st.order, barrier: st.barrier,
                            valid: true,
                            mem_id: 0,
                            idx: st.idx,
                            is_frag1: st.is_frag1,
                            cflow_hint: 0,
                            is_load: false,
                            phys_addr: st.phys_addr,
                            size: st.size,
                            data: if st.cbo_type == CBO_ZERO { 0 } else { st.data },
                            memory_type: st.memory_type,
                            issued: false,
                            done: nc_done,
                            ready_cycle: cyc,
                            resp_data: 0,
                            resp_beat_data: DCACHE_BEAT_ZERO,
                            bank_map: st.bank_map,
                            use_bank_map: st.use_bank_map && st.cbo_type == CBO_NONE,
                            excl: st.excl,
                            resp_exok: false,
                            resp_error: nc_fault,
                            seq_beat: nc_seq,
                            beat_next: 0,
                            seq: next_nc_seq,
                            endpoint: ep_key,
                            span_lo,
                            span_hi,
                            chi_order: ep_order,
                            chi_device: pure::mem_type_device(st.memory_type),
                            home_node: ep_home,
                            home_valid: ep_home_valid,
                            max_width: ep_max_width,
                            beat_data: st.beat_data,
                            sub_off: 0,
                            cur_addr: 0,
                            cur_size: 0,
                            resp_buf: CACHE_LINE_ZERO,
                        };
                        next_nc_seq = next_nc_seq.wrapping_add(1);
                        work_store = None;
                    }
                }
            }
        }

        // Record the store grant only when the store actually
        // used the arrays this cycle (consumed or merged); a
        // store held for permission or a snoop claims nothing,
        // so it cannot starve its subbank while it waits.
        if !store_sched_hold
            && store_sched_cacheable
            && (work_store.is_none() || arr_merge.is_some())
        {
            // Drain is a service class (spec 2.2): claim the
            // write-capable service port its gate peeked (an
            // aged reservation already claimed it).
            let cluster = pure::sched_cluster_geom(store_sched_index, NUM_CLUSTERS);
            if !store_aged_svc_claimed {
                let _ = self.sched_svc_claim(&mut sched, cluster, true);
            }
            if !self.sched_tag_claim(
                &mut sched, store_sched_index, store_sched_line, true,
            ) && !store_aged_granted
            {
                sched.onerw_violations =
                    sched.onerw_violations.wrapping_add(1);
            }
            if let Some(wy) = store_sched_way {
                if !self.sched_data_claim(
                    &mut sched,
                    store_sched_index,
                    wy,
                    store_sched_sectors,
                    store_sched_line,
                    true,
                ) && !store_aged_granted
                {
                    sched.onerw_violations =
                        sched.onerw_violations.wrapping_add(1);
                }
            }
        }
        if work_store.is_none() {
            sched_store_losses = 0;
        }

        // 1b. Load channel (N_RD ordinary slots, then confirmed
        // keeps from speculative captures in the same datapath;
        // a keep the intake cannot accept stays held, exactly
        // once, under its reserved capacity).
        // Fast-lane tag grant arbitration (spec 2.2): every
        // lane reaches every cluster, a request uses only its
        // target cluster, and each tag subbank grants one
        // operation. Aged lanes/keeps (AgeLimit losses) claim
        // first at rank 2, then lanes in rotating order, then
        // keeps by offer age. Same-line requests coalesce
        // into the one grant; a different line on the same
        // subbank RAM stays held and retries next cycle. NC
        // requests bypass the arrays and need no grant.
        let mut load_grant = [false; 64];
        {
            let mut attempted = [false; 64];
            let lane_start = sched_rr_lane;
            let mut pass = 0usize;
            while pass < 4 {
                let mut step = 0usize;
                while step < N_RD + PL2_KEEP_DEPTH {
                    // Candidate slot for this pass/step.
                    let cand: Option<usize> = if pass == 0 || pass == 2 {
                        if step < N_RD {
                            Some((lane_start + step) % N_RD)
                        } else {
                            None
                        }
                    } else if step < PL2_KEEP_DEPTH {
                        // Keeps in offer-age order.
                        let mut pick: Option<usize> = None;
                        let mut kk = 0usize;
                        while kk < PL2_KEEP_DEPTH {
                            if keeps[kk].valid && !attempted[N_RD + kk] {
                                let better = match pick {
                                    None => true,
                                    Some(b) => {
                                        keeps[kk].base_cycle < keeps[b - N_RD].base_cycle
                                    }
                                };
                                if better {
                                    pick = Some(N_RD + kk);
                                }
                            }
                            kk += 1;
                        }
                        pick
                    } else {
                        None
                    };
                    step += 1;
                    let slot = match cand {
                        Some(v) => v,
                        None => continue,
                    };
                    if attempted[slot] {
                        continue;
                    }
                    let (addr, aged) = if slot < N_RD {
                        match work_loads[slot] {
                            Some(r) if r.memory_type == MEM_TYPE_CACHEABLE => (
                                r.phys_addr,
                                sched_load_losses[slot] as usize >= PL2_AGE_LIMIT,
                            ),
                            _ => continue,
                        }
                    } else {
                        let k = keeps[slot - N_RD];
                        if !k.valid {
                            continue;
                        }
                        (
                            k.req.phys_addr,
                            cyc.wrapping_sub(k.base_cycle) as usize >= PL2_AGE_LIMIT,
                        )
                    };
                    if (pass == 0 || pass == 1) && !aged {
                        continue;
                    }
                    if pass >= 2 && aged && attempted[slot] {
                        continue;
                    }
                    attempted[slot] = true;
                    let la = pure::line_addr_of(addr);
                    let index = pure::extract_index(la, NUM_SETS);
                    // Confirmed retry (keep) is a service
                    // class (spec 2.2): its cluster service
                    // port gates the grant. The port is
                    // peeked before the tag claim, so a keep
                    // that loses the port claims no subbank
                    // and stays held exactly once; aged keeps
                    // arbitrate in the earlier passes.
                    let keep_cluster =
                        pure::sched_cluster_geom(index, NUM_CLUSTERS);
                    let svc_ok = slot < N_RD
                        || self.sched_svc_peek(&sched, keep_cluster, false);
                    if svc_ok && self.sched_tag_claim(&mut sched, index, la, false) {
                        load_grant[slot] = true;
                        if slot >= N_RD {
                            let _ = self
                                .sched_svc_claim(&mut sched, keep_cluster, false);
                        }
                        if slot < N_RD {
                            sched_rr_lane = (slot + 1) % N_RD;
                        }
                    } else if slot < N_RD && sched_load_losses[slot] < 255 {
                        sched_load_losses[slot] =
                            sched_load_losses[slot].wrapping_add(1);
                    } else if slot >= N_RD && !svc_ok {
                        sched.svc_deferrals =
                            sched.svc_deferrals.wrapping_add(1);
                    }
                }
                pass += 1;
            }
        }
        let mut li = 0;
        while li < N_RD + PL2_KEEP_DEPTH {
            let keep_info = if li >= N_RD && keeps[li - N_RD].valid {
                Some(keeps[li - N_RD])
            } else {
                None
            };
            let req_opt = if li < N_RD {
                work_loads[li]
            } else {
                match keep_info {
                    Some(k) => Some(k.req),
                    None => None,
                }
            };
            if let Some(req) = req_opt {
                // Maintenance serialization (spec 3.8): a demand
                // (ordinary or confirmed keep) for a line with a
                // FLUSH/INVAL still pending -- withdrawal done
                // but the maintenance itself not yet applied --
                // holds behind it and rechecks after. Without
                // this, a keep released by the withdrawal could
                // hit the departing copy and its refill push
                // would resurrect the line past the maintenance
                // acknowledgment.
                let req_la = pure::line_addr_of(req.phys_addr);
                let maint_pending_for_line = match work_ctrl {
                    Some(cmd0) => {
                        (cmd0.op == CBO_FLUSH || cmd0.op == CBO_INVAL || cmd0.op == CBO_INVAL_DESTRUCTIVE)
                            && pure::line_addr_of(cmd0.line_addr) == req_la
                    }
                    None => false,
                } || match work_store {
                    Some(st0) => {
                        st0.memory_type == MEM_TYPE_CACHEABLE
                            && st0.line_mask == 0
                            && (st0.cbo_type == CBO_FLUSH || st0.cbo_type == CBO_INVAL || st0.cbo_type == CBO_INVAL_DESTRUCTIVE)
                            && pure::line_addr_of(st0.phys_addr) == req_la
                    }
                    None => false,
                };
                if req.memory_type != MEM_TYPE_CACHEABLE {
                    // Exact NC/device shape, decided before any issue:
                    // a gap-free bank-map span issues as that span only;
                    // a scattered normal-NC beat sequences exact byte
                    // transfers; a scattered device/exclusive beat or an
                    // out-of-line map faults with no transfer. A zero-byte
                    // request completes with no transfer.
                    let beat_info = if req.use_bank_map {
                        pure::nc_beat_info(&req.bank_map)
                    } else {
                        0
                    };
                    let beat_count = beat_info & 0xFF;
                    let beat_contig = (beat_info >> 24) & 1 != 0;
                    let beat_bad = (beat_info >> 25) & 1 != 0;
                    let mut nc_seq = false;
                    let mut nc_done = false;
                    let mut nc_fault = false;
                    if req.use_bank_map {
                        if beat_bad {
                            nc_done = true;
                            nc_fault = true;
                        } else if beat_count == 0 {
                            nc_done = true;
                        } else if !beat_contig {
                            if req.memory_type == MEM_TYPE_NC && !req.excl {
                                nc_seq = true;
                            } else {
                                nc_done = true;
                                nc_fault = true;
                            }
                        }
                    } else if req.size == 0 {
                        nc_done = true;
                    } else if req.size > 8 {
                        // Scalar response data is u64; a wider exact
                        // transfer could not be delivered, so fault
                        // before issue instead of truncating.
                        nc_done = true;
                        nc_fault = true;
                    }
                    if !pure::mem_type_valid(req.memory_type) {
                        nc_done = true;
                        nc_fault = true;
                        nc_seq = false;
                    } else if pure::mem_type_device(req.memory_type)
                        && !req.use_bank_map
                        && req.size != 0
                        && pure::byte_offset(req.phys_addr).wrapping_add(req.size as usize)
                            > CACHE_BLK_SIZE
                    {
                        nc_done = true;
                        nc_fault = true;
                    }
                    // Endpoint classification (§§6.1/6.2) over
                    // the exact logical span, as the store
                    // intake: unsupported target/shape joins
                    // the existing fault form (slot completes
                    // with an error, no issue).
                    let (cls_addr, cls_size) = if req.use_bank_map {
                        let lo = ((beat_info >> 8) & 0xFF) as usize;
                        let hi = ((beat_info >> 16) & 0xFF) as usize;
                        if beat_count == 0 {
                            (req.phys_addr, 0)
                        } else {
                            (
                                pure::line_addr_of(req.phys_addr).wrapping_add(lo as u64),
                                hi.wrapping_sub(lo).wrapping_add(1),
                            )
                        }
                    } else {
                        (req.phys_addr, req.size as usize)
                    };
                    let (ep_key, ep_order, ep_home, ep_home_valid, ep_max_width, ep_fault) =
                        if nc_done {
                            (
                                pure::endpoint_key(req.phys_addr, req.memory_type),
                                pure::chi_order_of(req.memory_type),
                                0,
                                false,
                                0,
                                false,
                            )
                        } else {
                            self.classify_nc(cls_addr, cls_size, req.memory_type, req.excl, nc_seq)
                        };
                    if ep_fault {
                        nc_done = true;
                        nc_fault = true;
                        nc_seq = false;
                    }
                    let mut ni = 0;
                    while ni < NUM_NC {
                        if !ncs[ni].valid && self.ep_claim(&mut nc_eps, ep_key) {
                            ncs[ni] = NcSlot {tid: req.tid, order: req.order, barrier: false,
                                valid: true,
                                mem_id: 0,
                                idx: req.idx,
                                is_frag1: req.is_frag1,
                                cflow_hint: req.cflow_hint,
                                is_load: true,
                                phys_addr: req.phys_addr,
                                size: req.size,
                                data: 0,
                                memory_type: req.memory_type,
                                issued: false,
                                done: nc_done,
                            ready_cycle: cyc,
                                resp_data: 0,
                                resp_beat_data: DCACHE_BEAT_ZERO,
                                bank_map: req.bank_map,
                                use_bank_map: req.use_bank_map,
                                excl: req.excl,
                                resp_exok: false,
                                resp_error: nc_fault,
                                seq_beat: nc_seq,
                                beat_next: 0,
                                seq: next_nc_seq,
                                endpoint: ep_key,
                                span_lo: if req.use_bank_map {
                                    pure::line_addr_of(req.phys_addr)
                                } else {
                                    req.phys_addr
                                },
                                span_hi: if req.use_bank_map {
                                    pure::line_addr_of(req.phys_addr)
                                        .wrapping_add(CACHE_BLK_SIZE as u64)
                                } else {
                                    req.phys_addr.wrapping_add(req.size as u64)
                                },
                                chi_order: ep_order,
                                chi_device: pure::mem_type_device(req.memory_type),
                                home_node: ep_home,
                                home_valid: ep_home_valid,
                                max_width: ep_max_width,
                                beat_data: DCACHE_BEAT_ZERO,
                                sub_off: 0,
                                cur_addr: 0,
                                cur_size: 0,
                                resp_buf: CACHE_LINE_ZERO,
                            };
                            next_nc_seq = next_nc_seq.wrapping_add(1);
                            if li < N_RD {
                                work_loads[li] = None;
                            } else {
                                keeps[li - N_RD] = KEEP_ENTRY_EMPTY;
                            }
                            break;
                        }
                        ni += 1;
                    }
                } else if load_grant[li]
                    && !self.snoop_blocked(&snoops, pure::line_addr_of(req.phys_addr))
                    && !maint_pending_for_line
                {
                    let la = pure::line_addr_of(req.phys_addr);
                    if let Some(st) = work_store {
                        if pure::line_addr_of(st.phys_addr) == la {
                            li += 1;
                            continue;
                        }
                    }
                    let index = pure::extract_index(la, NUM_SETS);
                    let tg = pure::extract_tag(la, idx_bits);
                    let mut hit_way: Option<usize> = None;
                    let mut w = 0;
                    while w < ASSOC {
                        if self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] && self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] == tg {
                            hit_way = Some(w);
                            break;
                        }
                        w += 1;
                    }
                    if let Some(hw) = hit_way {
                        // R2: if want_refill, ensure push queue has existing or free slot.
                        let mut push_slot: Option<usize> = None;
                        if req.want_refill {
                            let mut pk = 0;
                            while pk < PUSH_DEPTH {
                                if push_q[pk].valid && push_q[pk].line_addr == la {
                                    push_slot = Some(pk);
                                    break;
                                }
                                pk += 1;
                            }
                            if push_slot.is_none() {
                                let mut pk2 = 0;
                                while pk2 < PUSH_DEPTH {
                                    if !push_q[pk2].valid {
                                        push_slot = Some(pk2);
                                        break;
                                    }
                                    pk2 += 1;
                                }
                            }
                        }
                        // Reserve the response token before accepting the
                        // hit; without one the load stays held instead of
                        // being consumed with its response dropped.
                        let mut hit_tok: Option<usize> = None;
                        let mut htk = tok_cursor % RESP_SLOTS;
                        let mut scanned_htk = 0usize;
                        while scanned_htk < RESP_SLOTS {
                            if !toks[htk].valid {
                                hit_tok = Some(htk);
                                break;
                            }
                            htk = htk.wrapping_add(1) % RESP_SLOTS;
                            scanned_htk += 1;
                        }
                        if hit_tok.is_some() && (!req.want_refill || push_slot.is_some()) {
                            // FO4 split (4.1): accept registers
                            // tag/way and the accept-cycle merge
                            // overlay only. Data capture plus
                            // resolve lands at accept+1, byte
                            // select at accept+2, route at
                            // ready_cycle. A maintenance clear of
                            // this way already staged this cycle
                            // (store channel orders before load)
                            // captures data now instead, so the
                            // departing copy still answers exactly
                            // as before (rare bypass).
                            let mut bypass_capture = false;
                            let mut vci = 0;
                            while vci < valid_clear_count {
                                if valid_clears[vci].index == index && valid_clears[vci].way == hw {
                                    bypass_capture = true;
                                }
                                vci += 1;
                            }
                            let mut merge_mask = 0u64;
                            let mut merge_data = CACHE_LINE_ZERO;
                            if let Some(m) = arr_merge {
                                if m.index == index && m.way == hw {
                                    merge_mask = m.mask;
                                    merge_data = m.data;
                                }
                            }
                            let captured_line = if bypass_capture {
                                // Sector enables as in the TAG
                                // data stage: full line for a
                                // push, selected sectors else.
                                let sector_mask = if push_slot.is_some() {
                                    PL2_SECTOR_MASK_ALL
                                } else {
                                    pure::sector_mask_of_load(
                                        pure::byte_offset(req.phys_addr),
                                        req.size as usize,
                                        req.use_bank_map,
                                        &req.bank_map,
                                    )
                                };
                                let mut se = 0usize;
                                while se < PL2_NUM_SECTORS {
                                    if (sector_mask.wrapping_shr(se as u32) & 1) != 0 {
                                        sector_rd_en[se] =
                                            sector_rd_en[se].wrapping_add(1);
                                    }
                                    se += 1;
                                }
                                pure::assemble_sectors(
                                    &self.state_data[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::set_in_bank_of(index, NUM_CLUSTERS, NUM_BANKS)][hw],
                                    sector_mask,
                                )
                            } else {
                                CACHE_LINE_ZERO
                            };
                            if let Some(tk) = hit_tok {
                                toks[tk] = RespToken {tid: req.tid, order: req.order,
                                    valid: true,
                                    kind: TOK_LOAD,
                                    idx: req.idx,
                                    is_frag1: req.is_frag1,
                                    cflow_hint: req.cflow_hint,
                                    data: 0,
                                    fault: 0,
                                    phys_addr: req.phys_addr,
                                    size: req.size,
                                    ready_cycle: match keep_info {
                                        Some(k) => k.base_cycle.wrapping_add(l2_lat_u64),
                                        None => cyc.wrapping_add(l2_lat_u64),
                                    },
                                    gate_wb: None,
                                    gate_ok: false,
                                    beat_data: DCACHE_BEAT_ZERO,
                                    bank_map: req.bank_map,
                                    use_bank_map: req.use_bank_map,
                                    // §6.3: exclusive form is NC-only;
                                    // a cacheable hit performs no
                                    // monitor operation, verdict clear.
                                    exok: false,
                                    stage: if bypass_capture {
                                        TOK_STAGE_CAPTURED
                                    } else {
                                        TOK_STAGE_TAG
                                    },
                                    stage_due: cyc.wrapping_add(1),
                                    hit_index: index,
                                    hit_way: hw,
                                    stage_line: captured_line,
                                    merge_mask,
                                    merge_data,
                                    push_slot,
                                    seq: 0,
                                };
                                toks[tk].seq = tok_seq;
                                tok_seq = tok_seq.wrapping_add(1);
                                self.ret_insert(&mut ret_load, &toks, tk);
                                tok_cursor = tk.wrapping_add(1) % RESP_SLOTS;
                            }
                            if touch_count < 4 {
                                touches[touch_count] = SetWay { index, way: hw };
                                touch_count = touch_count.wrapping_add(1);
                            }
                            // Return hint (4.2): verified hit,
                            // correct prediction and the response
                            // token just reserved; expected LSQ
                            // edge is the token edge plus the L1D
                            // overlay and delivery edges (4.1).
                            if let Some(k) = keep_info {
                                if k.pred_correct && self.pl2_return_hint.rdy() {
                                    self.pl2_return_hint.call(Pl2ReturnHint {
                                        lane: k.lane,
                                        tid: k.tid,
                                        idx: req.idx,
                                        is_frag1: req.is_frag1,
                                        cflow_hint: req.cflow_hint,
                                        expected_edge: k
                                            .base_cycle
                                            .wrapping_add(l2_lat_u64)
                                            .wrapping_add(2),
                                    });
                                }
                            }
                            if self.state_pf_tag_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][hw] && pf_tag_clear_count < 4 {
                                self.pf_fb_enqueue(
                                    &mut pf_fb,
                                    self.state_pf_tag_ipf[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][hw],
                                    self.state_pf_tag_src[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][hw],
                                    PF_EV_USEFUL,
                                );
                                pf_tag_clears[pf_tag_clear_count] = SetWay { index, way: hw };
                                pf_tag_clear_count = pf_tag_clear_count.wrapping_add(1);
                            }
                            // Verified demand hit trains the way
                            // predictor (3.2); a refill push sets D
                            // presence before L1 can accept (2.4).
                            // Predictor update is rank 5: it
                            // loses to a predictor read or an
                            // earlier update on the same
                            // subbank, with no functional effect
                            // (spec 2.2/3.2).
                            if pred_train_count < 4
                                && self.sched_pred_try_claim(&mut sched, index)
                            {
                                pred_trains[pred_train_count] = SetWay {
                                    index: pure::pred_index(la, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS, TAG_ROWS),
                                    way: hw,
                                };
                                pred_train_count = pred_train_count.wrapping_add(1);
                            }
                            if push_slot.is_some() && pres_d_set_count < 4 {
                                pres_d_sets[pres_d_set_count] = SetWay { index, way: hw };
                                pres_d_set_count = pres_d_set_count.wrapping_add(1);
                            }
                            if let Some(ps) = push_slot {
                                if push_q[ps].valid {
                                    // Existing entry keeps its
                                    // data stage; fresh-at-send
                                    // recomputes content. The
                                    // bypass capture fills it now.
                                    if bypass_capture {
                                        push_q[ps].line_data = pure::merge_masked(
                                            &captured_line,
                                            merge_mask,
                                            &merge_data,
                                        );
                                        push_q[ps].data_ready = true;
                                    }
                                    push_q[ps].upd_cycle = cyc;
                                } else {
                                    push_q[ps] = PushEntry {
                                        valid: true,
                                        line_addr: la,
                                        line_data: if bypass_capture {
                                            pure::merge_masked(
                                                &captured_line,
                                                merge_mask,
                                                &merge_data,
                                            )
                                        } else {
                                            CACHE_LINE_ZERO
                                        },
                                        enq_cycle: cyc,
                                        upd_cycle: cyc,
                                        data_ready: bypass_capture,
                                    };
                                }
                            }
                            if li < N_RD {
                                work_loads[li] = None;
                            } else {
                                keeps[li - N_RD] = KEEP_ENTRY_EMPTY;
                            }
                        }
                    } else if {
                        // One acquisition per key (5.1): a load
                        // miss for a line whose CleanUnique is
                        // still presented waits for the grant
                        // to retire; a hit above needs no
                        // permission and proceeds.
                        let mut live = false;
                        let mut ui = 0;
                        while ui < PL2_PERM_UPG_SLOTS {
                            if perm_upgs[ui].valid
                                && perm_upgs[ui].sent
                                && perm_upgs[ui].line_addr == la
                            {
                                live = true;
                            }
                            ui += 1;
                        }
                        live
                    } {
                        // Held load; rechecks next cycle.
                    } else {
                        // Miss: coalesce into ALLOCATED/MEM_ISSUED CLS_LOAD MSHR or allocate.
                        let lw = PL2Waiter {tid: req.tid, order: req.order, barrier: false,
                            idx: req.idx,
                            is_frag1: req.is_frag1,
                            cflow_hint: req.cflow_hint,
                            want_refill: req.want_refill,
                            memory_type: req.memory_type,
                            is_load: true,
                            phys_addr: req.phys_addr,
                            size: req.size,
                            line_data: CACHE_LINE_ZERO,
                            drain_mask: 0,
                            resp_issued: false,
                            accept_cycle: match keep_info {
                                Some(k) => k.base_cycle,
                                None => cyc,
                            },
                            bank_map: req.bank_map,
                            use_bank_map: req.use_bank_map,
                            excl: req.excl,
                            resp_needed: false,
                        };
                        let mut attached = false;
                        let mut late_conflict = false;
                        let mut k = 0;
                        while k < NUM_MSHRS {
                            if mshrs[k].valid && mshrs[k].line_addr == la {
                                if mshrs[k].access_class == CLS_LOAD
                                    && (mshrs[k].phase == TXN_PHASE_SELECT
                                        || mshrs[k].phase == TXN_PHASE_READY
                                        || mshrs[k].phase == TXN_PHASE_ACTIVE)
                                {
                                    // Replay of a waiter owner: no
                                    // second waiter (spec 2.3);
                                    // its destination still merges.
                                    let mut replay = false;
                                    let mut wi = 0;
                                    while wi < mshrs[k].num_waiters && wi < MAX_W {
                                        if pure::waiter_replay_load(&mshrs[k].waiters[wi], &lw) {
                                            replay = true;
                                        }
                                        wi += 1;
                                    }
                                    if replay {
                                        if req.want_refill {
                                            mshrs[k].push_needed = true;
                                        }
                                        if mshrs[k].pf_kind != 0 {
                                            mshrs[k].pf_promoted = true;
                                        }
                                        attached = true;
                                    } else if mshrs[k].num_waiters < MAX_W {
                                        let nw = mshrs[k].num_waiters;
                                        mshrs[k].waiters[nw] = lw;
                                        mshrs[k].num_waiters = nw.wrapping_add(1);
                                        if req.want_refill {
                                            mshrs[k].push_needed = true;
                                        }
                                        if mshrs[k].pf_kind != 0 {
                                            // §3.7 demand promotion of a hint.
                                            mshrs[k].pf_promoted = true;
                                        }
                                        attached = true;
                                    } else {
                                        // Waiter-full: backpressure the
                                        // held load; never allocate a
                                        // second same-line MSHR.
                                        late_conflict = true;
                                    }
                                } else {
                                    // Incompatible (store
                                    // acquisition or settling
                                    // entry): retain the held
                                    // load and recheck (3.3).
                                    late_conflict = true;
                                }
                                break;
                            }
                            k += 1;
                        }
                        if !attached && !late_conflict {
                            // Demand-reserve admission (2.3):
                            // demand never consumes
                            // WriteReserve; refused, the held
                            // load/keep rechecks.
                            let mut free_k: Option<usize> = None;
                            let mut free_n = 0usize;
                            let mut demand_occ = 0usize;
                            let mut write_occ = 0usize;
                            let mut j = 0;
                            while j < NUM_MSHRS {
                                if !mshrs[j].valid {
                                    free_n = free_n.wrapping_add(1);
                                    if free_k.is_none() {
                                        free_k = Some(j);
                                    }
                                } else if mshrs[j].access_class == CLS_STORE {
                                    write_occ = write_occ.wrapping_add(1);
                                } else if mshrs[j].pf_kind == 0 || mshrs[j].pf_promoted {
                                    demand_occ = demand_occ.wrapping_add(1);
                                }
                                j += 1;
                            }
                            if !pure::alloc_admitted(
                                ALLOC_DEMAND,
                                free_n,
                                demand_occ,
                                write_occ,
                                NUM_MSHRS,
                            ) {
                                free_k = None;
                            }
                            if let Some(fk) = free_k {
                                let mut e = pure::mshr_entry_empty::<MAX_W>();
                                e.valid = true;
                                e.state = ST_ALLOCATED;
                                e.phase = TXN_PHASE_SELECT;
                                e.line_addr = la;
                                e.index = index;
                                e.tag = tg;
                                e.access_class = CLS_LOAD;
                                e.push_needed = req.want_refill;
                                e.num_waiters = 1;
                                e.waiters[0] = lw;
                                mshrs[fk] = e;
                                attached = true;
                            }
                        }
                        if attached {
                            if li < N_RD {
                                work_loads[li] = None;
                            } else {
                                keeps[li - N_RD] = KEEP_ENTRY_EMPTY;
                            }
                        }
                    }
                }
            }
            li += 1;
        }

        {
            let mut li2 = 0usize;
            while li2 < N_RD {
                let reset = match work_loads[li2] {
                    None => true,
                    Some(r) => r.memory_type != MEM_TYPE_CACHEABLE,
                };
                if reset {
                    sched_load_losses[li2] = 0;
                }
                li2 += 1;
            }
        }

        // 1c. CacheCtrl maintenance command (dual trigger §3.7).
        // FLUSH/INVAL withdraws L1 copies first (spec 3.8); any
        // maintenance for a snoop key holds behind the snoop.
        if let Some(cmd0) = work_ctrl {
            if cmd0.op == CBO_FLUSH || cmd0.op == CBO_INVAL || cmd0.op == CBO_INVAL_DESTRUCTIVE {
                let la0 = pure::line_addr_of(cmd0.line_addr);
                if !self.snoop_blocked(&snoops, la0) {
                    let index0 = pure::extract_index(la0, NUM_SETS);
                    let tg0 = pure::extract_tag(la0, idx_bits);
                    let mut w0 = 0;
                    while w0 < ASSOC {
                        if self.state_valid[pure::cluster_of(index0, NUM_CLUSTERS)][pure::bank_of(index0, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index0, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index0, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w0] && self.state_tag[pure::cluster_of(index0, NUM_CLUSTERS)][pure::bank_of(index0, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index0, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index0, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w0] == tg0 {
                            let pi = self.state_pres_i[pure::cluster_of(index0, NUM_CLUSTERS)][pure::bank_of(index0, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index0, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index0, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w0];
                            let pd = self.state_pres_d[pure::cluster_of(index0, NUM_CLUSTERS)][pure::bank_of(index0, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index0, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index0, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w0];
                            if pi || pd {
                                self.alloc_internal_snoop(
                                    &mut snoops,
                                    &mut next_snoop_id_alloc,
                                    &mut next_snoop_seq,
                                    SNOOP_KIND_MAINT,
                                    la0,
                                    pi,
                                    pd,
                                );
                            }
                            break;
                        }
                        w0 += 1;
                    }
                }
            }
        }
        let ctrl_snoop_hold = match work_ctrl {
            Some(cmd0) => self.snoop_blocked(&snoops, pure::line_addr_of(cmd0.line_addr)),
            None => false,
        };
        // A FLUSH/INVAL clearing a way whose hit data stage is
        // still pending defers one cycle (rare): the data
        // capture at the next tick start lands first, then
        // maintenance serializes behind it as before.
        let ctrl_tag_hold = match work_ctrl {
            Some(cmd0) if cmd0.op == CBO_FLUSH || cmd0.op == CBO_INVAL || cmd0.op == CBO_INVAL_DESTRUCTIVE => {
                let la0 = pure::line_addr_of(cmd0.line_addr);
                let mut hold = false;
                let mut ti = 0;
                while ti < RESP_SLOTS {
                    if toks[ti].valid
                        && toks[ti].kind == TOK_LOAD
                        && toks[ti].stage == TOK_STAGE_TAG
                        && pure::line_addr_of(toks[ti].phys_addr) == la0
                    {
                        hold = true;
                    }
                    ti += 1;
                }
                hold
            }
            _ => false,
        };
        // Maintenance array grant (spec 2.2): rank 3, or the
        // rank-2 aged claim taken before intake. A loss holds
        // the command and ages it toward AgeLimit.
        let mut ctrl_sched_index = 0usize;
        let mut ctrl_sched_line = 0u64;
        let mut ctrl_sched_way: Option<usize> = None;
        let mut ctrl_sched_hold = false;
        let mut ctrl_sched_present = false;
        if let Some(cmd0) = work_ctrl {
            ctrl_sched_present = true;
            ctrl_sched_line = pure::line_addr_of(cmd0.line_addr);
            ctrl_sched_index = pure::extract_index(ctrl_sched_line, NUM_SETS);
            let tg0 = pure::extract_tag(ctrl_sched_line, idx_bits);
            ctrl_sched_way = self.sched_resident_way(ctrl_sched_index, tg0);
            if !ctrl_sched_granted {
                let tag_ok = ctrl_aged_tag_claimed
                    || self.sched_tag_peek(
                        &sched, ctrl_sched_index, ctrl_sched_line, true,
                    );
                let data_ok = ctrl_aged_data_claimed
                    || match ctrl_sched_way {
                        Some(wy) => self.sched_data_peek(
                            &sched, ctrl_sched_index, wy, 0xF, ctrl_sched_line, true,
                        ),
                        None => true,
                    };
                // Maintenance is a service class (spec
                // 2.2): the write-capable service port of
                // its cluster gates it. Drain/keep occupancy
                // and aged reservations are already in the
                // ledger; a loss holds the command exactly
                // once and ages it toward the rank-2
                // reservation above.
                let svc_ok = ctrl_svc_claimed
                    || self.sched_svc_peek(
                        &sched,
                        pure::sched_cluster_geom(ctrl_sched_index, NUM_CLUSTERS),
                        true,
                    );
                ctrl_sched_hold = !(tag_ok && data_ok && svc_ok);
                if ctrl_sched_hold && sched_ctrl_losses < 255 {
                    sched_ctrl_losses = sched_ctrl_losses.wrapping_add(1);
                    sched.tag_conflicts = sched.tag_conflicts.wrapping_add(1);
                    if tag_ok && data_ok && !svc_ok {
                        sched.svc_deferrals =
                            sched.svc_deferrals.wrapping_add(1);
                    }
                }
            }
        }
        let ctrl_snoop_hold = ctrl_snoop_hold || ctrl_tag_hold || ctrl_sched_hold;
        if let Some(cmd) = if ctrl_snoop_hold { None } else { work_ctrl } {
            let la = pure::line_addr_of(cmd.line_addr);
            let index = pure::extract_index(la, NUM_SETS);
            let tg = pure::extract_tag(la, idx_bits);
            let mut way_opt: Option<usize> = None;
            let mut w = 0;
            while w < ASSOC {
                if self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] && self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] == tg {
                    way_opt = Some(w);
                    break;
                }
                w += 1;
            }
            let is_destructive = cmd.op == CBO_INVAL_DESTRUCTIVE;
            let is_inval = cmd.op == CBO_INVAL || is_destructive;
            let is_flush = cmd.op == CBO_FLUSH;
            let is_clean = cmd.op == CBO_CLEAN;
            let mut dirty_now = match way_opt {
                Some(wy) => self.state_dirty[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy],
                None => false,
            };
            let mut line_now = match way_opt {
                Some(wy) => {
                    let mut se = 0usize;
                    while se < PL2_NUM_SECTORS {
                        sector_rd_en[se] = sector_rd_en[se].wrapping_add(1);
                        se += 1;
                    }
                    pure::assemble_sectors(&self.state_data[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::set_in_bank_of(index, NUM_CLUSTERS, NUM_BANKS)][wy], PL2_SECTOR_MASK_ALL)
                }
                None => CACHE_LINE_ZERO,
            };
            if let (Some(wy), Some(m)) = (way_opt, arr_merge) {
                if m.index == index && m.way == wy {
                    line_now = pure::merge_masked(&line_now, m.mask, &m.data);
                    dirty_now = true;
                }
            }
            // §3.8: as store-channel INVAL above, plain INVAL
            // carries no destructive permission, so a dirty
            // INVAL writes back (flush semantics) before the
            // ack; a destructive INVAL discards with no
            // copyback and issues MakeInvalid.
            let need_wb = dirty_now && (is_clean || is_flush || is_inval) && !is_destructive;
            // §3.8/5.1: absent/clean does not suppress the
            // external maintenance request (see the
            // store-channel form above).
            let need_rec = need_wb || self.chi_demand_wire;
            let mut wb_slot: Option<usize> = None;
            if need_rec {
                let mut wi = 0;
                while wi < NUM_WB {
                    if !wbs[wi].valid {
                        wb_slot = Some(wi);
                        break;
                    }
                    wi += 1;
                }
            }
            // Same serialization as store-channel maintenance: hold while
            // a same-line MSHR or older writeback is live, and reserve
            // the ack token before any side effect.
            let mut maint_hazard = false;
            let mut hk = 0;
            while hk < NUM_MSHRS {
                if mshrs[hk].valid && mshrs[hk].line_addr == la {
                    maint_hazard = true;
                    break;
                }
                hk += 1;
            }
            let mut hw2 = 0;
            while hw2 < NUM_WB {
                if wbs[hw2].valid && wbs[hw2].line_addr == la {
                    maint_hazard = true;
                    break;
                }
                hw2 += 1;
            }
            // Spec 3.8: maintenance serializes with writes
            // and upgrades for the key. A held write, a live
            // CleanUnique slot, or an unfinished CAS for the
            // line completes first; the command then acts on
            // the resulting copy and cannot be undone by a
            // later merge or grant.
            if let Some(st) = work_store {
                if st.memory_type == MEM_TYPE_CACHEABLE && pure::line_addr_of(st.phys_addr) == la {
                    maint_hazard = true;
                }
            }
            {
                let mut ui = 0;
                while ui < PL2_PERM_UPG_SLOTS {
                    if perm_upgs[ui].valid && perm_upgs[ui].line_addr == la {
                        maint_hazard = true;
                    }
                    ui += 1;
                }
                let mut ak = 0;
                while ak < 2 {
                    if ads[ak].valid && !ads[ak].done && pure::line_addr_of(ads[ak].paddr) == la {
                        maint_hazard = true;
                    }
                    ak += 1;
                }
            }
            let mut maint_tok: Option<usize> = None;
            let mut mtk = tok_cursor % RESP_SLOTS;
            let mut scanned_mtk = 0usize;
            while scanned_mtk < RESP_SLOTS {
                if !toks[mtk].valid {
                    maint_tok = Some(mtk);
                    break;
                }
                mtk = mtk.wrapping_add(1) % RESP_SLOTS;
                scanned_mtk += 1;
            }
            if !maint_hazard && maint_tok.is_some() && (!need_rec || wb_slot.is_some()) {
                // Maintenance supersedes a joined
                // returned-state report, as on the store
                // channel above.
                {
                    let mut ji = 0;
                    while ji < PL2_PERM_JOIN_SLOTS {
                        if let Some(joined) = perm_join[ji] {
                            if pure::line_addr_of(joined.line_addr) == la {
                                if is_inval || is_flush {
                                    perm_join[ji] = None;
                                } else if is_clean {
                                    perm_join[ji] = Some(PermUpdate {
                                        space: pure::key_space(la),
                                        line_addr: la,
                                        state: match joined.state {
                                            CohState::SharedDirty => CohState::SharedClean,
                                            CohState::UniqueDirty => CohState::UniqueClean,
                                            other => other,
                                        },
                                    });
                                }
                            }
                        }
                        ji += 1;
                    }
                }
                if is_inval || is_flush {
                    if suppressed_count < 2 {
                        suppressed_lines[suppressed_count] = la;
                        suppressed_count = suppressed_count.wrapping_add(1);
                    }
                    if let Some(wy) = way_opt {
                        if valid_clear_count < 4 {
                            valid_clears[valid_clear_count] = SetWay { index, way: wy };
                            valid_clear_count = valid_clear_count.wrapping_add(1);
                        }
                    }
                }
                if is_inval || is_flush {
                    if let Some(wy) = way_opt {
                        if self.state_pf_tag_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy] && pf_tag_clear_count < 4 {
                            self.pf_fb_enqueue(
                                &mut pf_fb,
                                self.state_pf_tag_ipf[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy],
                                self.state_pf_tag_src[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy],
                                PF_EV_UNUSED,
                            );
                            pf_tag_clears[pf_tag_clear_count] = SetWay { index, way: wy };
                            pf_tag_clear_count = pf_tag_clear_count.wrapping_add(1);
                        }
                    }
                }
                if let Some(ws) = wb_slot {
                    let wy = match way_opt {
                        Some(wy) => wy,
                        None => 0,
                    };
                    wbs[ws] = WbEntry {
                        valid: true,
                        line_addr: la,
                        line_data: if need_wb {
                            line_now
                        } else {
                            CACHE_LINE_ZERO
                        },
                        mem_id: 0,
                        issued: false,
                        wseq: if way_opt.is_some() {
                            self.state_line_wseq[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy]
                        } else {
                            0
                        },
                        retain: is_clean,
                        dirty_generation: if way_opt.is_some() {
                            self.state_dirty_gen[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy]
                        } else {
                            0
                        },
                        loc_index: index,
                        loc_way: wy,
                        permission: if way_opt.is_some() {
                            pure::coh_state_of(
                                self.state_shared[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy],
                                self.state_dirty[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy],
                            )
                        } else {
                            CohState::Invalid
                        },
                        release_phase: VICTIM_RELEASE_CAPTURED,
                        copyback_id: next_copyback_seq,
                        resv_generation: 0,
                        resv_valid: false,
                        chi_op: if need_wb {
                            if is_clean {
                                ChiReqOp::WriteCleanFull
                            } else {
                                ChiReqOp::WriteBackFull
                            }
                        } else {
                            pure::maint_chi_op(cmd.op)
                        },
                        cmo_after: if need_wb && self.chi_demand_wire {
                            cmd.op
                        } else {
                            0
                        },
                    };
                    next_copyback_seq = next_copyback_seq.wrapping_add(1);
                    if need_wb && dirty_clear_count < 4 {
                        dirty_clears[dirty_clear_count] = SetWay { index, way: wy };
                        dirty_clear_count = dirty_clear_count.wrapping_add(1);
                    }
                }
                if let Some(tk) = maint_tok {
                    toks[tk] = RespToken {tid: 0, order: 0,
                        valid: true,
                        kind: TOK_ACK,
                        idx: 0,
                        is_frag1: false,
                        cflow_hint: 0,
                        data: cmd.tag as u64,
                        fault: 0,
                        phys_addr: 0,
                        size: 0,
                        ready_cycle: cyc,
                        gate_wb: wb_slot,
                        gate_ok: false,
                        beat_data: DCACHE_BEAT_ZERO,
                        bank_map: DCACHE_BANK_MAP_EMPTY,
                        use_bank_map: false,
                        exok: false,
                        stage: TOK_STAGE_DONE,
                        stage_due: 0,
                        hit_index: 0,
                        hit_way: 0,
                        stage_line: CACHE_LINE_ZERO,
                        merge_mask: 0,
                        merge_data: CACHE_LINE_ZERO,
                        push_slot: None,
                        seq: 0,
                    };
                    toks[tk].seq = tok_seq;
                    tok_seq = tok_seq.wrapping_add(1);
                    self.ret_insert(&mut ret_ack, &toks, tk);
                    tok_cursor = tk.wrapping_add(1) % RESP_SLOTS;
                    work_ctrl = None;
                }
            }
        }

        // Apply P8 push suppressions immediately to push_q + MSHR push gates.
        let mut si = 0;
        while si < suppressed_count {
            let sl = suppressed_lines[si];
            let mut pk = 0;
            while pk < PUSH_DEPTH {
                if push_q[pk].valid && push_q[pk].line_addr == sl {
                    push_q[pk] = PUSH_ENTRY_EMPTY;
                }
                pk += 1;
            }
            let mut mk = 0;
            while mk < NUM_MSHRS {
                if mshrs[mk].valid && mshrs[mk].line_addr == sl && mshrs[mk].push_needed {
                    mshrs[mk].push_done = true;
                }
                mk += 1;
            }
            si += 1;
        }

        if work_ctrl.is_none() && ctrl_sched_present {
            // Maintenance is a service class (spec 2.2):
            // claim the write-capable port its gate peeked
            // (an aged reservation already claimed it).
            let cluster = pure::sched_cluster_geom(ctrl_sched_index, NUM_CLUSTERS);
            if !ctrl_svc_claimed {
                let _ = self.sched_svc_claim(&mut sched, cluster, true);
            }
            if !ctrl_sched_granted {
                if !ctrl_aged_tag_claimed
                    && !self.sched_tag_claim(
                        &mut sched, ctrl_sched_index, ctrl_sched_line, true,
                    )
                {
                    sched.onerw_violations =
                        sched.onerw_violations.wrapping_add(1);
                }
                if let Some(wy) = ctrl_sched_way {
                    if !ctrl_aged_data_claimed
                        && !self.sched_data_claim(
                            &mut sched, ctrl_sched_index, wy, 0xF, ctrl_sched_line, true,
                        )
                    {
                        sched.onerw_violations =
                            sched.onerw_violations.wrapping_add(1);
                    }
                }
            }
            sched_ctrl_losses = 0;
        }

        // 1d. Service / A/D / order intake (§§1.2-1.4). Admission was
        // gated at the callee by per-class queue depth; shapes that
        // cannot issue complete as fault/feedback entries here so
        // every accepted request has exactly one response.
        if let Some(req) = self.pending_ic_req.try_consume() {
            if req.valid {
                let mut si = 0;
                while si < 32 {
                    if !svcs[si].valid {
                        let bad = req.size == 0
                            || req.size > CACHE_BLK_SIZE
                            || pure::byte_offset(req.paddr).wrapping_add(req.size) > CACHE_BLK_SIZE;
                        svcs[si] = SvcEntry {
                            valid: true,
                            kind: SVC_IC,
                            id: req.mshr_id,
                            tid: req.tid,
                            paddr: req.paddr,
                            size: req.size as u8,
                            epoch: 0,
                            dest: PF_DEST_ICACHE,
                            source_id: 0,
                            done: bad,
                            fault: if bad { 1 } else { 0 },
                            data: CACHE_LINE_ZERO,
                            accept_cycle: cyc,
                            merged_waiting: false,
                            fill_waiting: false,
                        };
                        break;
                    }
                    si += 1;
                }
            }
        }
        if let Some(req) = self.pending_mmu_req.try_consume() {
            let mut si = 0;
            while si < 32 {
                if !svcs[si].valid {
                    // §3.6: an aligned PTE read selects eight bytes.
                    let bad = req.size != 8 || (req.paddr & 7) != 0;
                    svcs[si] = SvcEntry {
                        valid: true,
                        kind: SVC_MMU_RD,
                        id: req.id,
                        tid: 0,
                        paddr: req.paddr,
                        size: 8,
                        epoch: 0,
                        dest: PF_DEST_PL2,
                        source_id: 0,
                        done: bad,
                        fault: if bad { 1 } else { 0 },
                        data: CACHE_LINE_ZERO,
                        accept_cycle: cyc,
                        merged_waiting: false,
                        fill_waiting: false,
                    };
                    break;
                }
                si += 1;
            }
        }
        // Prefetch intake, both queues share the policy (§3.7).
        let mut pf_in = 0usize;
        while pf_in < 2 {
            let (kind, is_ipf, req_opt) = if pf_in == 0 {
                (SVC_IPF, true, self.pending_ipf_req.try_consume())
            } else {
                (SVC_DPF, false, self.pending_dpf_req.try_consume())
            };
            if let Some(req) = req_opt {
                let la = pure::line_addr_of(req.line_addr);
                if req.destination > PF_DEST_L1D || (req.attributes & PF_ATTR_CACHEABLE) == 0 {
                    self.pf_fb_enqueue(&mut pf_fb, is_ipf, req.source_id, PF_EV_REJECTED);
                } else {
                    let mut dup = false;
                    let mut si = 0;
                    while si < 32 {
                        if svcs[si].valid
                            && (svcs[si].kind == SVC_IPF || svcs[si].kind == SVC_DPF)
                            && pure::line_addr_of(svcs[si].paddr) == la
                        {
                            dup = true;
                            break;
                        }
                        si += 1;
                    }
                    if dup {
                        // Duplicate hint merges into the live one;
                        // the redundant copy drops (§3.7).
                        self.pf_fb_enqueue(&mut pf_fb, is_ipf, req.source_id, PF_EV_DROPPED);
                    } else {
                        let mut sj = 0;
                        while sj < 32 {
                            if !svcs[sj].valid {
                                svcs[sj] = SvcEntry {
                                    valid: true,
                                    kind,
                                    id: req.source_id,
                                    tid: 0,
                                    paddr: la,
                                    size: CACHE_BLK_SIZE as u8,
                                    epoch: req.epoch,
                                    dest: req.destination,
                                    source_id: req.source_id,
                                    done: false,
                                    fault: 0,
                                    data: CACHE_LINE_ZERO,
                                    accept_cycle: cyc,
                                    merged_waiting: false,
                                    fill_waiting: false,
                                };
                                break;
                            }
                            sj += 1;
                        }
                    }
                }
            }
            pf_in += 1;
        }
        if let Some(req) = self.pending_ad_write.try_consume() {
            let mut ai = 0;
            while ai < 2 {
                if !ads[ai].valid {
                    ads[ai] = AdEntry {
                        valid: true,
                        paddr: req.paddr,
                        expected_pte: req.expected_pte,
                        new_pte: req.new_pte,
                        id: req.id,
                        done: false,
                        success: false,
                        fault: 0,
                        accept_cycle: cyc,
                    };
                    break;
                }
                ai += 1;
            }
        }
        // Order intake: consume only when a slot is free and
        // no live entry carries the same `(tid, id)`. The
        // ready gate already guarantees a slot at acceptance;
        // the free-slot check here keeps a full table from
        // ever silently losing an accepted cut, and the
        // identity check keeps a duplicate from becoming a
        // second live entry. Either way the request stays in
        // the intake register (ready stays low) and installs
        // on a later cycle, with watermarks taken at install.
        if self.pending_order_req.valid() {
            let req = self.pending_order_req.peek();
            let mut dup = false;
            let mut di = 0;
            while di < NUM_ORDER {
                if orders[di].valid && orders[di].tid == req.tid && orders[di].id == req.id {
                    dup = true;
                    break;
                }
                di += 1;
            }
            if !dup {
                let mut oi = 0;
                while oi < NUM_ORDER {
                    if !orders[oi].valid {
                        orders[oi] = OrderEntry {
                            valid: true,
                            tid: req.tid,
                            cut: req.cut,
                            pred: req.pred,
                            succ: req.succ,
                            id: req.id,
                            nc_cut_seq: next_nc_seq,
                            write_cut: next_write_seq,
                        };
                        let _ = self.pending_order_req.try_consume();
                        break;
                    }
                    oi += 1;
                }
            }
        }

        // =================================================================
        // PHASE 2: FILL (pl2_mem_resp intake, install, dirty victim WB)
        // =================================================================
        let mut install_mshr_idx: Option<usize> = None;

        if let Some(resp) = mem_resp_opt {
            let mut matched = false;
            let mut k = 0;
            while k < NUM_MSHRS {
                if mshrs[k].valid
                    && mshrs[k].phase == TXN_PHASE_ACTIVE
                    && mshrs[k].mem_id == resp.id
                    && match resp_op {
                        None => true,
                        Some(op) => {
                            (op == ChiReqOp::ReadClean
                                || op == ChiReqOp::ReadUnique
                                || op == ChiReqOp::MakeUnique)
                                && (resp_addr & (((1u64 << PA_BITS) - 1) | (1u64 << 63)))
                                    == (mshrs[k].line_addr & (((1u64 << PA_BITS) - 1) | (1u64 << 63)))
                        }
                    }
                {
                    matched = true;
                    // A fill returning Invalid without an error
                    // code granted no copy: fault the demand,
                    // install nothing (5.1).
                    let fill_error = resp.error || resp_state == Some(CohState::Invalid);
                    if fill_error {
                        // No installation: the reserved way
                        // releases with the fault settlement.
                        self.release_resv(&mut resvs, &mut mshrs, k);
                        mshrs[k].fault = 1;
                        mshrs[k].push_needed = false;
                        mshrs[k].push_done = true;
                        mshrs[k].state = ST_PUSH_PENDING;
                        // ACTIVE->SETTLE on the terminal
                        // failure, then SETTLE->RETIRE in
                        // the same cycle: the fault is
                        // decided, waiter discharge remains.
                        mshrs[k].phase = TXN_PHASE_RETIRE;
                        mshrs[k].protected = false;
                        mshrs[k].fill_done_cycle = cyc;
                        if mshrs[k].access_class == CLS_STORE {
                            set_drain_err = true;
                            // §3.9 store_merge_fill platform event.
                            if async_merge.is_none() {
                                async_merge = Some(AsyncFault {
                                    space: pure::key_space(mshrs[k].line_addr),
                                    kind: PL2_ASYNC_STORE_MERGE_FILL,
                                    line_addr: pure::key_pa(mshrs[k].line_addr),
                                    hart: usize::MAX,
                                    priv_mode: 3,
                                });
                            }
                        }
                    } else {
                        mshrs[k].fill_data = resp.data;
                        if let Some(st) = resp_state {
                            mshrs[k].fill_state = st;
                            mshrs[k].fill_state_valid = true;
                        }
                        mshrs[k].state = ST_FILL_DONE;
                        mshrs[k].phase = TXN_PHASE_SETTLE;
                        mshrs[k].fill_done_cycle = cyc;
                        install_mshr_idx = Some(k);
                    }
                    break;
                }
                k += 1;
            }
            if !matched {
                let mut wk = 0;
                while wk < NUM_WB {
                    if wbs[wk].valid
                        && wbs[wk].issued
                        && wbs[wk].mem_id == resp.id
                        && match resp_op {
                            None => true,
                            Some(op) => {
                                op == wbs[wk].chi_op
                                    && (resp_addr & (((1u64 << PA_BITS) - 1) | (1u64 << 63)))
                                        == (wbs[wk].line_addr & (((1u64 << PA_BITS) - 1) | (1u64 << 63)))
                            }
                        }
                    {
                        matched = true;
                        // A5: cover is about to disappear; staged
                        // consumers take the writeback version
                        // first. A maintenance/Evict record owns
                        // no data version to patch from.
                        let wb_la = wbs[wk].line_addr;
                        let wb_data = wbs[wk].line_data;
                        if pure::is_copyback_op(wbs[wk].chi_op) {
                            self.patch_consumers(
                                wb_la,
                                &wb_data,
                                u64::MAX,
                                &mut toks,
                                &mut push_q,
                                &mut mshrs,
                                &mut svcs,
                            );
                        }
                        // A retained clean (WriteCleanFull)
                        // confirms the resident permission from
                        // the returned state; a failed clean
                        // cannot certify a clean copy, so the
                        // dirty obligation is restored on the
                        // resident way (3.9/5.1). An Invalid
                        // return for a retained copy is a
                        // failed clean, never a silent discard.
                        let wb_error =
                            resp.error || (wbs[wk].retain && resp_state == Some(CohState::Invalid));
                        if wbs[wk].retain {
                            // The retained-clean completion is
                            // the newer permission event: a
                            // joined report must not drain
                            // over it.
                            let mut ji = 0;
                            while ji < PL2_PERM_JOIN_SLOTS {
                                if let Some(joined) = perm_join[ji] {
                                    if pure::line_addr_of(joined.line_addr) == wb_la {
                                        perm_join[ji] = None;
                                    }
                                }
                                ji += 1;
                            }
                            let r_index = pure::extract_index(wb_la, NUM_SETS);
                            let r_tag = pure::extract_tag(wb_la, idx_bits);
                            let mut rw = 0;
                            while rw < ASSOC {
                                if self.state_valid[pure::cluster_of(r_index, NUM_CLUSTERS)][pure::bank_of(r_index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(r_index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(r_index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][rw]
                                    && self.state_tag[pure::cluster_of(r_index, NUM_CLUSTERS)][pure::bank_of(r_index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(r_index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(r_index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][rw] == r_tag
                                    && shared_op_count < PL2_SHARED_OPS
                                {
                                    // A successful clean clears
                                    // only the obligation for its
                                    // matching snapshot (3.3): a
                                    // write after the snapshot
                                    // bumped the dirty generation,
                                    // so its bytes keep their dirty
                                    // obligation (and permission)
                                    // and need another clean or
                                    // copyback before removal. A
                                    // same-tick merge orders after
                                    // this delta in commit and
                                    // re-dirties the way itself.
                                    if self.state_dirty_gen[pure::cluster_of(r_index, NUM_CLUSTERS)][pure::bank_of(r_index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(r_index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(r_index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][rw]
                                        != wbs[wk].dirty_generation
                                        || wbs[wk].loc_index != r_index
                                        || wbs[wk].loc_way != rw
                                    {
                                        victim_dirty_again_count =
                                            victim_dirty_again_count.wrapping_add(1);
                                        break;
                                    }
                                    let (sh, di) = if wb_error {
                                        // A failed copyback restores
                                        // the dirty obligation; a
                                        // failed CleanShared changes
                                        // no resident state (it
                                        // certifies nothing, and
                                        // fabricates no dirty bit).
                                        (
                                            self.state_shared[pure::cluster_of(r_index, NUM_CLUSTERS)][pure::bank_of(r_index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(r_index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(r_index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][rw],
                                            if pure::is_copyback_op(wbs[wk].chi_op) {
                                                true
                                            } else {
                                                self.state_dirty[pure::cluster_of(r_index, NUM_CLUSTERS)][pure::bank_of(r_index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(r_index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(r_index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][rw]
                                            },
                                        )
                                    } else {
                                        match resp_state {
                                            Some(CohState::SharedClean) => (true, false),
                                            Some(CohState::SharedDirty) => (true, true),
                                            Some(CohState::UniqueDirty) => (false, true),
                                            _ => (false, false),
                                        }
                                    };
                                    shared_ops[shared_op_count] = SharedOp {
                                        index: r_index,
                                        way: rw,
                                        tag: r_tag,
                                        shared: sh,
                                        dirty: di,
                                        apply_dirty: true,
                                        after_merge: false,
                                    };
                                    shared_op_count = shared_op_count.wrapping_add(1);
                                    break;
                                }
                                rw += 1;
                            }
                        }
                        if wb_error && pure::is_copyback_op(wbs[wk].chi_op) {
                            // §3.9 store_writeback platform
                            // event: failed copyback of visible
                            // dirty bytes only. A failed
                            // CMO/Evict loses no dirty bytes;
                            // it faults the gated maintenance
                            // token below instead.
                            set_wb_err = true;
                            if async_wb.is_none() {
                                async_wb = Some(AsyncFault {
                                    space: pure::key_space(wb_la),
                                    kind: PL2_ASYNC_STORE_WRITEBACK,
                                    line_addr: pure::key_pa(wb_la),
                                    hart: usize::MAX,
                                    priv_mode: 3,
                                });
                            }
                        }
                        if !wb_error && wbs[wk].cmo_after != 0 {
                            // Local work done: the external
                            // maintenance operation follows from
                            // the same record (spec 3.8). The
                            // gated ack stays gated for its
                            // exactly-once completion; a failed
                            // copyback above suppresses it.
                            wbs[wk].chi_op = pure::maint_chi_op(wbs[wk].cmo_after);
                            wbs[wk].cmo_after = 0;
                            wbs[wk].issued = false;
                            wbs[wk].line_data = CACHE_LINE_ZERO;
                            break;
                        }
                        wbs[wk] = WB_ENTRY_EMPTY;
                        // Maintenance completion: the ack waits for the
                        // writeback to complete in memory, not merely to
                        // issue. (An error still releases the ack; the
                        // sticky wb error records the failure; a gated
                        // store token also carries fault=1, while the
                        // CacheCtrl ack has no fault field.)
                        let mut tk = 0;
                        while tk < RESP_SLOTS {
                            if toks[tk].valid && toks[tk].gate_wb == Some(wk) {
                                toks[tk].gate_ok = true;
                                if wb_error {
                                    toks[tk].fault = 1;
                                }
                            }
                            tk += 1;
                        }
                        break;
                    }
                    wk += 1;
                }
            }
            if !matched {
                let mut nk = 0;
                while nk < NUM_NC {
                    if ncs[nk].valid
                        && ncs[nk].issued
                        && !ncs[nk].done
                        && ncs[nk].mem_id == resp.id
                        && match resp_op {
                            None => true,
                            Some(op) => {
                                (op == ChiReqOp::ReadNoSnp
                                    || op == ChiReqOp::WriteNoSnpFull
                                    || op == ChiReqOp::WriteNoSnpPtl)
                                    && (resp_addr & (((1u64 << PA_BITS) - 1) | (1u64 << 63)))
                                        == (ncs[nk].cur_addr & (((1u64 << PA_BITS) - 1) | (1u64 << 63)))
                                    && resp_size == ncs[nk].cur_size
                            }
                        }
                    {
                        if ncs[nk].seq_beat {
                            // One exact byte landed for lane `beat_next`.
                            let lane = ncs[nk].beat_next as usize;
                            if resp.error {
                                ncs[nk].done = true;
                                ncs[nk].ready_cycle = cyc;
                                ncs[nk].resp_error = true;
                            } else {
                                if lane < 16 {
                                    ncs[nk].resp_beat_data[lane] = resp.data[0];
                                }
                                // Advance to the next present lane.
                                let mut nxt = lane.wrapping_add(1);
                                while nxt < 16 && !ncs[nk].bank_map[nxt].present {
                                    nxt += 1;
                                }
                                if nxt >= 16 {
                                    ncs[nk].done = true;
                                    ncs[nk].ready_cycle = cyc;
                                } else {
                                    ncs[nk].beat_next = nxt as u8;
                                    ncs[nk].issued = false;
                                }
                            }
                        } else if resp_op.is_some()
                            && !resp.error
                            && (ncs[nk].sub_off as usize).wrapping_add(ncs[nk].cur_size as usize)
                                < if ncs[nk].use_bank_map {
                                    let info = pure::nc_beat_info(&ncs[nk].bank_map);
                                    (((info >> 16) & 0xFF) as usize)
                                        .wrapping_sub(((info >> 8) & 0xFF) as usize)
                                        .wrapping_add(1)
                                } else {
                                    ncs[nk].size as usize
                                }
                        {
                            // One partitioned sub-transfer of an
                            // exact normal-NC span landed (6.1):
                            // assemble span-relative and issue
                            // the next chunk; the slot stays
                            // live and ordered until the span
                            // completes or faults.
                            let base = ncs[nk].sub_off as usize;
                            let mut bi = 0usize;
                            while bi < ncs[nk].cur_size as usize
                                && base.wrapping_add(bi) < CACHE_BLK_SIZE
                            {
                                ncs[nk].resp_buf[base.wrapping_add(bi)] = resp.data[bi];
                                bi += 1;
                            }
                            ncs[nk].sub_off = ncs[nk].sub_off.wrapping_add(ncs[nk].cur_size);
                            ncs[nk].issued = false;
                        } else {
                            // Final sub-transfer: fold its bytes
                            // into the assembled span so the
                            // derivation below sees the whole
                            // exact span in span order.
                            let mut final_data = resp.data;
                            if resp_op.is_some() && !resp.error {
                                let base = ncs[nk].sub_off as usize;
                                let mut bi = 0usize;
                                while bi < ncs[nk].cur_size as usize
                                    && base.wrapping_add(bi) < CACHE_BLK_SIZE
                                {
                                    ncs[nk].resp_buf[base.wrapping_add(bi)] = resp.data[bi];
                                    bi += 1;
                                }
                                final_data = ncs[nk].resp_buf;
                            }
                            ncs[nk].done = true;
                            ncs[nk].ready_cycle = cyc;
                            ncs[nk].resp_error = resp.error;
                            // §6.3: relay the monitor verdict as
                            // returned; a fault carries no verdict.
                            ncs[nk].resp_exok = resp.exok && !resp.error;
                            if resp.error || !ncs[nk].use_bank_map {
                                ncs[nk].resp_data = if resp.error {
                                    0
                                } else {
                                    pure::extract_bytes(&final_data, 0, ncs[nk].size as usize)
                                };
                                ncs[nk].resp_beat_data = DCACHE_BEAT_ZERO;
                            } else {
                                // Exact span response: byte 0 of the
                                // response is the span's lowest offset.
                                let info = pure::nc_beat_info(&ncs[nk].bank_map);
                                let lo = ((info >> 8) & 0xFF) as usize;
                                let mut beat = DCACHE_BEAT_ZERO;
                                let mut bn = 0usize;
                                while bn < 16 {
                                    if ncs[nk].bank_map[bn].present {
                                        let off =
                                            bn.wrapping_add(16usize.wrapping_mul(
                                                ncs[nk].bank_map[bn].bankaddr as usize,
                                            ));
                                        if off >= lo && off.wrapping_sub(lo) < CACHE_BLK_SIZE {
                                            beat[bn] = final_data[off.wrapping_sub(lo)];
                                        }
                                    }
                                    bn += 1;
                                }
                                ncs[nk].resp_beat_data = beat;
                                let poff = pure::byte_offset(ncs[nk].phys_addr);
                                ncs[nk].resp_data = if poff >= lo {
                                    pure::extract_bytes(
                                        &final_data,
                                        poff.wrapping_sub(lo),
                                        ncs[nk].size as usize,
                                    )
                                } else {
                                    0
                                };
                            }
                        }
                        break;
                    }
                    nk += 1;
                }
            }
        }

        // Fill deferral bound (spec 2.2 rank 2): an aged fill
        // that claimed its subbank installs this cycle, ahead
        // of an arrival-triggered younger fill. Without this
        // the arrival pick took the one install slot every
        // cycle and the aged claim only blocked demands on
        // its subbank while the fill itself never installed.
        // The displaced arrival stays ST_FILL_DONE and
        // installs on a later cycle, exactly once.
        if let Some(aged_mk) = aged_install_granted {
            install_mshr_idx = Some(aged_mk);
        }
        // Protected replay (spec 3.4/2.2 rank 2) picks ahead
        // of an arrival-triggered or ordinary settling entry:
        // the oldest REPLAY entry re-enters SELECT below and
        // secures its way before younger settle work installs.
        // An aged granted fill already holds its RAM claims
        // and keeps the slot; the replay entry stays REPLAY
        // that cycle.
        if aged_install_granted.is_none() {
            let mut k = 0;
            let mut prot: Option<usize> = None;
            while k < NUM_MSHRS {
                if mshrs[k].valid && mshrs[k].phase == TXN_PHASE_REPLAY {
                    let better = match prot {
                        None => true,
                        Some(b) => {
                            mshrs[k].fill_done_cycle < mshrs[b].fill_done_cycle
                        }
                    };
                    if better {
                        prot = Some(k);
                    }
                }
                k += 1;
            }
            if prot.is_some() {
                install_mshr_idx = prot;
            }
        }
        // If no arrival triggered install, pick the oldest
        // settling MSHR (age within the class, spec 2.2),
        // not the lowest slot.
        if install_mshr_idx.is_none() {
            let mut k = 0;
            while k < NUM_MSHRS {
                if mshrs[k].valid
                    && (mshrs[k].phase == TXN_PHASE_SETTLE
                        || mshrs[k].phase == TXN_PHASE_REPLAY)
                {
                    let better = match install_mshr_idx {
                        None => true,
                        Some(b) => {
                            mshrs[k].fill_done_cycle < mshrs[b].fill_done_cycle
                        }
                    };
                    if better {
                        install_mshr_idx = Some(k);
                    }
                }
                k += 1;
            }
        }

        if let Some(mk) = install_mshr_idx {
            if mshrs[mk].phase == TXN_PHASE_REPLAY {
                // REPLAY->SELECT with protected priority: the
                // entry secures a way and repeats section 3.3
                // below. The returned line already sits in
                // the guaranteed fill sink (spec 3.4), so the
                // protected SELECT secures the reservation
                // and reaches the install decision in this
                // cycle without a reissue; waiter identities
                // and their result credits are untouched.
                mshrs[mk].phase = TXN_PHASE_SELECT;
                txn_replay_select_count =
                    txn_replay_select_count.wrapping_add(1);
            }
            // Reserved-way install grant (spec 3.3/3.4):
            // the check and the first destructive write
            // share this exclusive grant for the way. An
            // acquisition that never left PL2 (full-line
            // overwrite) acquires here; a stale reference
            // (revoked prefetch) reacquires and retries
            // next cycle, as does a victim dirtied again
            // or with changed permission after reservation.
            let mut resv_defer = false;
            if !self.resv_matches(&resvs, &mshrs, mk) {
                let stale = mshrs[mk].resv.valid;
                let acq = self.try_acquire_resv(
                    &mut resvs,
                    &mut mshrs,
                    &wbs,
                    mk,
                    idx_bits,
                    a_lvls,
                    false,
                    None,
                    true,
                );
                if acq == 1 || acq == 2 {
                    resv_acquire_count = resv_acquire_count.wrapping_add(1);
                    if acq == 2 {
                        resv_revoke_count = resv_revoke_count.wrapping_add(1);
                    }
                    if stale {
                        resv_stale_reject_count =
                            resv_stale_reject_count.wrapping_add(1);
                        resv_defer = true;
                    }
                } else {
                    if stale {
                        resv_stale_reject_count =
                            resv_stale_reject_count.wrapping_add(1);
                    }
                    if acq == 3 {
                        resv_wrap_drain_count = resv_wrap_drain_count.wrapping_add(1);
                    }
                    resv_defer = true;
                }
            }
            let m0 = mshrs[mk];
            let index = m0.index;
            let mut existing: Option<usize> = None;
            let mut w = 0;
            while w < ASSOC {
                if self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] && self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] == m0.tag {
                    existing = Some(w);
                    break;
                }
                w += 1;
            }
            // Install recheck (3.3): owner and generation
            // matched above; now victim key, permission,
            // dirty state/generation and (below) L1
            // acknowledgments. A victim cleaned or
            // invalidated meanwhile is safe to install
            // over; a different valid key, a victim
            // dirtied again, or a permission change
            // defeats the check and repeats section 3.3
            // under a new generation next cycle. A
            // matching invalidation or victim write is
            // exactly what these mismatches record.
            if !resv_defer && self.resv_matches(&resvs, &mshrs, mk) {
                let way = mshrs[mk].resv.way;
                let snap = mshrs[mk].victim;
                let cur_valid = self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][way];
                let cur_la = if cur_valid {
                    pure::line_addr_from(self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][way], index, idx_bits)
                } else {
                    0
                };
                if snap.valid && cur_valid && cur_la != snap.line_addr {
                    resv_stale_reject_count = resv_stale_reject_count.wrapping_add(1);
                    resvs[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][way].valid = false;
                    let acq = self.try_acquire_resv(
                        &mut resvs,
                        &mut mshrs,
                        &wbs,
                        mk,
                        idx_bits,
                        a_lvls,
                        false,
                        None,
                        true,
                    );
                    if acq == 1 || acq == 2 {
                        resv_acquire_count = resv_acquire_count.wrapping_add(1);
                        if acq == 2 {
                            resv_revoke_count = resv_revoke_count.wrapping_add(1);
                        }
                    } else if acq == 3 {
                        resv_wrap_drain_count = resv_wrap_drain_count.wrapping_add(1);
                    }
                    resv_defer = true;
                } else if snap.valid && cur_valid {
                    let cur_dirty = self.state_dirty[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][way];
                    let dirty_again = cur_dirty
                        && (self.state_dirty_gen[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][way] != snap.dirty_generation
                            || !snap.dirty);
                    let cur_perm = pure::coh_state_of(
                        self.state_shared[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][way],
                        cur_dirty,
                    );
                    // A completed clean (dirty cleared, same
                    // key) is the safe direction and
                    // installs without a retry; every other
                    // permission change rechecks.
                    let perm_changed = cur_perm != snap.permission
                        && !(snap.dirty && !cur_dirty);
                    if dirty_again || perm_changed {
                        if dirty_again {
                            victim_dirty_again_count =
                                victim_dirty_again_count.wrapping_add(1);
                        }
                        resv_stale_reject_count =
                            resv_stale_reject_count.wrapping_add(1);
                        // Seek another way first (3.4):
                        // the dirtied/changed victim keeps
                        // its way when an unreserved way
                        // can take the install. With no
                        // other way, secure the copyback
                        // under a refreshed reservation
                        // (new generation + fresh snapshot;
                        // on wrap-alias the reservation
                        // releases and reacquisition
                        // drains) and repeat.
                        resvs[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][way].valid = false;
                        let acq = self.try_acquire_resv(
                            &mut resvs,
                            &mut mshrs,
                            &wbs,
                            mk,
                            idx_bits,
                            a_lvls,
                            false,
                            Some(way),
                            false,
                        );
                        if acq == 1 || acq == 2 {
                            resv_acquire_count =
                                resv_acquire_count.wrapping_add(1);
                        } else {
                            if acq == 3 {
                                resv_wrap_drain_count =
                                    resv_wrap_drain_count.wrapping_add(1);
                            }
                            let acq2 = self.try_acquire_resv(
                                &mut resvs,
                                &mut mshrs,
                                &wbs,
                                mk,
                                idx_bits,
                                a_lvls,
                                false,
                                None,
                                false,
                            );
                            if acq2 == 1 || acq2 == 2 {
                                resv_acquire_count =
                                    resv_acquire_count.wrapping_add(1);
                            } else if acq2 == 3 {
                                resv_wrap_drain_count =
                                    resv_wrap_drain_count.wrapping_add(1);
                            }
                        }
                        resv_defer = true;
                    } else {
                        mshrs[mk].victim =
                            self.victim_snapshot(index, way, idx_bits);
                    }
                } else {
                    // Victim invalid (or was invalid at
                    // reservation): refresh and install.
                    mshrs[mk].victim = self.victim_snapshot(index, way, idx_bits);
                }
            }
            let m = mshrs[mk];
            let reserved_way = if m.resv.valid {
                Some(m.resv.way)
            } else {
                None
            };
            // The reserved way is the install way. A copy
            // of the new key resident in another way (a
            // refresh that landed meanwhile) installs
            // there and releases the reservation instead
            // of evicting its victim.
            let victim = match existing {
                Some(ew) if reserved_way != Some(ew) => ew,
                _ => match reserved_way {
                    Some(rw) => rw,
                    None => match existing {
                        Some(ew) => ew,
                        None => 0,
                    },
                },
            };
            // Defer if same-tick merge/clear targets the victim way.
            let mut conflict = resv_defer || self.snoop_install_blocked(&snoops, m.line_addr);
            // A victim under a live CleanUnique upgrade is
            // not reused until the grant retires and the held
            // write merges or reacquires (spec 3.8/5.1: each
            // key serializes upgrades with replacement).
            if existing.is_none() && self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][victim] {
                let v_la = pure::line_addr_from(self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][victim], index, idx_bits);
                let mut ui = 0;
                while ui < PL2_PERM_UPG_SLOTS {
                    if perm_upgs[ui].valid && perm_upgs[ui].line_addr == v_la {
                        conflict = true;
                    }
                    ui += 1;
                }
            }
            // Inclusive replacement (spec 2.4/5.4): a victim with
            // L1 presence is withdrawn before its way is reused;
            // installation waits for the L1 acknowledgments
            // (presence clears only on ack).
            if !resv_defer
                && existing.is_none()
                && self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][victim]
                && (self.state_pres_i[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][victim] || self.state_pres_d[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][victim])
            {
                let v_la = pure::line_addr_from(self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][victim], index, idx_bits);
                if !self.snoop_blocked(&snoops, v_la) {
                    self.alloc_internal_snoop(
                        &mut snoops,
                        &mut next_snoop_id_alloc,
                        &mut next_snoop_seq,
                        SNOOP_KIND_VICTIM,
                        v_la,
                        self.state_pres_i[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][victim],
                        self.state_pres_d[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][victim],
                    );
                }
                mshrs[mk].victim.release_phase = VICTIM_RELEASE_WITHDRAWING;
                conflict = true;
            }
            if let Some(mg) = arr_merge {
                if mg.index == index && mg.way == victim {
                    conflict = true;
                }
            }
            // A pending hit tag stage reads its way next
            // cycle; reusing that way for a different key
            // defers the install one cycle (rare). A same-key
            // refresh install patches the token instead.
            if existing.is_none() {
                let mut ti = 0;
                while ti < RESP_SLOTS {
                    if toks[ti].valid
                        && toks[ti].kind == TOK_LOAD
                        && toks[ti].stage == TOK_STAGE_TAG
                        && toks[ti].hit_index == index
                        && toks[ti].hit_way == victim
                    {
                        conflict = true;
                    }
                    ti += 1;
                }
            }
            let mut ci = 0;
            while ci < valid_clear_count {
                if valid_clears[ci].index == index && valid_clears[ci].way == victim {
                    conflict = true;
                }
                ci += 1;
            }
            // Fill write grant (spec 2.2): installation writes
            // the tag row and every sector of the victim way.
            // A contested subbank or way/sector defers the
            // install one cycle; waiter data already returned
            // from the fill buffer is unaffected.
            if (aged_install_granted != Some(mk)
                && !self.sched_tag_peek(&sched, index, m.line_addr, true))
                || !(aged_install_granted == Some(mk)
                    && aged_install_data_granted)
                    && !self.sched_data_peek(
                        &sched, index, victim, 0xF, m.line_addr, true,
                    )
            {
                conflict = true;
                sched.tag_conflicts = sched.tag_conflicts.wrapping_add(1);
            }
            let mut di = 0;
            while di < dirty_clear_count {
                if dirty_clears[di].index == index && dirty_clears[di].way == victim {
                    conflict = true;
                }
                di += 1;
            }
            // A same-tick permission/dirty delta or L1
            // presence set on the victim way is not yet in
            // the resident state the recheck above read:
            // defer one cycle so the recheck sees it (a
            // matching invalidation or victim write defeats
            // the stale check, spec 3.3; presence created
            // this tick must withdraw before reuse, 2.4).
            // The commit tag-check would otherwise drop the
            // delta against the new key.
            let mut soi = 0;
            while soi < shared_op_count {
                if shared_ops[soi].index == index && shared_ops[soi].way == victim {
                    conflict = true;
                }
                soi += 1;
            }
            if existing.is_none() {
                let mut psi = 0;
                while psi < pres_d_set_count {
                    if pres_d_sets[psi].index == index && pres_d_sets[psi].way == victim {
                        conflict = true;
                    }
                    psi += 1;
                }
                let mut pii = 0;
                while pii < pres_i_set_count {
                    if pres_i_sets[pii].index == index && pres_i_sets[pii].way == victim {
                        conflict = true;
                    }
                    pii += 1;
                }
            }
            let victim_dirty = existing.is_none()
                && self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][victim]
                && self.state_dirty[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][victim];
            // Clean victim drop (spec 5.1): a UniqueClean or
            // SharedClean victim leaves with an Evict
            // transaction so the home directory drops the
            // sharer exactly once, when a record slot is
            // free. Silent removal remains permitted for a
            // clean copy, so a full record pool never defers
            // the install (no common-case deferral); the
            // legacy port has no Evict form and stays silent.
            let victim_clean = existing.is_none()
                && self.chi_demand_wire
                && self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][victim]
                && !self.state_dirty[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][victim];
            let mut wb_slot: Option<usize> = None;
            if victim_dirty || victim_clean {
                let mut wi = 0;
                while wi < NUM_WB {
                    if !wbs[wi].valid {
                        wb_slot = Some(wi);
                        break;
                    }
                    wi += 1;
                }
            }
            if !conflict && (!victim_dirty || wb_slot.is_some()) {
                if aged_install_granted != Some(mk)
                    && !self.sched_tag_claim(&mut sched, index, m.line_addr, true)
                {
                    sched.onerw_violations =
                        sched.onerw_violations.wrapping_add(1);
                }
                if !(aged_install_granted == Some(mk)
                    && aged_install_data_granted)
                    && !self.sched_data_claim(
                        &mut sched, index, victim, 0xF, m.line_addr, true,
                    )
                {
                    sched.onerw_violations =
                        sched.onerw_violations.wrapping_add(1);
                }
                if let Some(ws) = wb_slot {
                    // The victim copyback owns the coherent
                    // snapshot and its dirty generation
                    // before issue (3.3); it may issue in
                    // parallel with later work, and the
                    // dirty obligation transfers to this
                    // record at the install commit. A direct
                    // sector write never overwrites a live
                    // victim: this capture precedes the
                    // destructive install write in the same
                    // exclusive grant. A clean victim's Evict
                    // record owns no snapshot: the install
                    // proceeds in parallel and a snoop for
                    // the old line answers from its absent
                    // state while the Evict completes.
                    if victim_dirty {
                        let mut se = 0usize;
                        while se < PL2_NUM_SECTORS {
                            sector_rd_en[se] = sector_rd_en[se].wrapping_add(1);
                            se += 1;
                        }
                    }
                    let v_la = pure::line_addr_from(self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][victim], index, idx_bits);
                    wbs[ws] = WbEntry {
                        valid: true,
                        line_addr: v_la,
                        line_data: if victim_dirty {
                            pure::assemble_sectors(&self.state_data[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::set_in_bank_of(index, NUM_CLUSTERS, NUM_BANKS)][victim], PL2_SECTOR_MASK_ALL)
                        } else {
                            CACHE_LINE_ZERO
                        },
                        mem_id: 0,
                        issued: false,
                        wseq: if victim_dirty {
                            self.state_line_wseq[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][victim]
                        } else {
                            // An Evict is not a write: it never
                            // holds an order cut (spec 6.3).
                            u64::MAX
                        },
                        retain: false,
                        dirty_generation: self.state_dirty_gen[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][victim],
                        loc_index: index,
                        loc_way: victim,
                        permission: pure::coh_state_of(
                            self.state_shared[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][victim],
                            self.state_dirty[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][victim],
                        ),
                        release_phase: VICTIM_RELEASE_CAPTURED,
                        copyback_id: next_copyback_seq,
                        resv_generation: m.resv.generation,
                        resv_valid: m.resv.valid,
                        chi_op: if victim_dirty {
                            ChiReqOp::WriteBackFull
                        } else {
                            ChiReqOp::Evict
                        },
                        cmo_after: 0,
                    };
                    next_copyback_seq = next_copyback_seq.wrapping_add(1);
                }
                if existing.is_none()
                    && self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][victim]
                    && self.state_pf_tag_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][victim]
                    && pf_tag_clear_count < 4
                {
                    // §3.7 replacement before use reports unused.
                    self.pf_fb_enqueue(
                        &mut pf_fb,
                        self.state_pf_tag_ipf[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][victim],
                        self.state_pf_tag_src[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][victim],
                        PF_EV_UNUSED,
                    );
                    pf_tag_clears[pf_tag_clear_count] = SetWay { index, way: victim };
                    pf_tag_clear_count = pf_tag_clear_count.wrapping_add(1);
                }
                let mut merged = match existing {
                    Some(ew) => {
                        let mut se = 0usize;
                        while se < PL2_NUM_SECTORS {
                            sector_rd_en[se] = sector_rd_en[se].wrapping_add(1);
                            se += 1;
                        }
                        pure::assemble_sectors(&self.state_data[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::set_in_bank_of(index, NUM_CLUSTERS, NUM_BANKS)][ew], PL2_SECTOR_MASK_ALL)
                    }
                    None => m.fill_data,
                };
                if m.access_class == CLS_STORE {
                    let mut wi = 0;
                    while wi < m.num_waiters && wi < MAX_W {
                        let wt = m.waiters[wi];
                        if wt.drain_mask != 0 {
                            merged = pure::merge_masked(&merged, wt.drain_mask, &wt.line_data);
                        }
                        wi += 1;
                    }
                }
                // Returned permission decides install state
                // (5.1) when the wire supplied it: Shared
                // installs Shared, a dirty return keeps the
                // obligation. A store merge always dirties;
                // if a ReadUnique returned Shared the merged
                // copy installs SharedDirty (bytes preserved,
                // a later write upgrades) rather than
                // discarding accepted drain bytes. Legacy
                // fills carry no state and keep the form
                // below.
                let returned_shared = m.fill_state_valid
                    && (m.fill_state == CohState::SharedClean
                        || m.fill_state == CohState::SharedDirty);
                let returned_dirty = m.fill_state_valid
                    && (m.fill_state == CohState::SharedDirty
                        || m.fill_state == CohState::UniqueDirty);
                // Joined returned-state report for this line
                // (spec 5.1): a legacy fill carries no state,
                // so the joined report decides the install
                // permission and a joined dirty obligation is
                // retained. A demand-wire fill state is the
                // newer acquisition return and supersedes the
                // joined report, which retires here either
                // way so it cannot apply to a later fill.
                let mut joined_state: Option<CohState> = None;
                {
                    let mut ji = 0;
                    while ji < PL2_PERM_JOIN_SLOTS {
                        if let Some(joined) = perm_join[ji] {
                            if pure::line_addr_of(joined.line_addr) == m.line_addr {
                                joined_state = Some(joined.state);
                                perm_join[ji] = None;
                            }
                        }
                        ji += 1;
                    }
                }
                let joined_applies = joined_state.is_some() && !m.fill_state_valid;
                if joined_applies {
                    perm_join_applied_count = perm_join_applied_count.wrapping_add(1);
                }
                let joined_shared = joined_applies
                    && (joined_state == Some(CohState::SharedClean)
                        || joined_state == Some(CohState::SharedDirty));
                let joined_dirty = joined_applies
                    && (joined_state == Some(CohState::SharedDirty)
                        || joined_state == Some(CohState::UniqueDirty));
                let install_dirty = m.access_class == CLS_STORE
                    || returned_dirty
                    || joined_dirty
                    || match existing {
                        Some(ew) => self.state_dirty[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][ew],
                        None => false,
                    };
                arr_install = Some(ArrInstallOp {
                    index,
                    way: victim,
                    tag: m.tag,
                    data: merged,
                    dirty: install_dirty,
                    // Wire fill: the returned state. Legacy
                    // fill: a load refresh of a resident line
                    // preserves its permission and a new load
                    // fill installs UniqueClean; a store
                    // acquisition is Unique.
                    shared: if m.fill_state_valid {
                        returned_shared
                    } else if joined_applies {
                        joined_shared
                    } else {
                        m.access_class != CLS_STORE
                            && match existing {
                                Some(ew) => self.state_shared[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][ew],
                                None => false,
                            }
                    },
                    wseq: m.wseq,
                });
                if m.access_class == CLS_STORE {
                    let mut ui = 0;
                    while ui < PL2_PERM_UPG_SLOTS {
                        if perm_upgs[ui].valid && perm_upgs[ui].line_addr == m.line_addr {
                            perm_upgs[ui] = PERM_UPG_SLOT_EMPTY;
                        }
                        ui += 1;
                    }
                }
                self.patch_consumers(
                    m.line_addr,
                    &merged,
                    u64::MAX,
                    &mut toks,
                    &mut push_q,
                    &mut mshrs,
                    &mut svcs,
                );
                mshrs[mk].fill_data = merged;
                mshrs[mk].state = ST_PUSH_PENDING;
                // SETTLE->RETIRE: installation is decided;
                // waiter/push discharge remains.
                mshrs[mk].phase = TXN_PHASE_RETIRE;
                mshrs[mk].protected = false;
                // Installation publishes the new key only
                // with the complete returned line in the
                // install commit; the old key loses
                // visibility in that same commit, before
                // any byte of the new line is visible.
                // The reservation releases with it.
                mshrs[mk].victim.release_phase = if wb_slot.is_some() {
                    VICTIM_RELEASE_COPYBACK
                } else {
                    VICTIM_RELEASE_DONE
                };
                self.release_resv(&mut resvs, &mut mshrs, mk);
                if m.push_needed && !self.snoop_blocked(&snoops, m.line_addr) {
                    let mut ps: Option<usize> = None;
                    let mut pk = 0;
                    while pk < PUSH_DEPTH {
                        if push_q[pk].valid && push_q[pk].line_addr == m.line_addr {
                            ps = Some(pk);
                            break;
                        }
                        pk += 1;
                    }
                    if ps.is_none() {
                        let mut pk2 = 0;
                        while pk2 < PUSH_DEPTH {
                            if !push_q[pk2].valid {
                                ps = Some(pk2);
                                break;
                            }
                            pk2 += 1;
                        }
                    }
                    if let Some(slot) = ps {
                        if push_q[slot].valid {
                            push_q[slot].line_data = merged;
                            push_q[slot].upd_cycle = cyc;
                            push_q[slot].data_ready = true;
                        } else {
                            push_q[slot] = PushEntry {
                                valid: true,
                                line_addr: m.line_addr,
                                line_data: merged,
                                enq_cycle: cyc,
                                upd_cycle: cyc,
                                data_ready: true,
                            };
                        }
                        mshrs[mk].push_enq_cycle = cyc;
                        if pres_d_set_count < 4 {
                            pres_d_sets[pres_d_set_count] = SetWay { index, way: victim };
                            pres_d_set_count = pres_d_set_count.wrapping_add(1);
                        }
                    }
                }
            } else if resv_defer {
                // SETTLE lost its reservation with the install
                // (and any waiter/push obligation) unresolved:
                // enter REPLAY. Waiter identities, order and
                // result credits are preserved exactly; the
                // old CHI identity and critical-beat obligation
                // are cleared so no late beat or retry can
                // redirect a response to this entry, and the
                // entry re-enters SELECT with protected
                // priority at the next install grant. The
                // reservation reference itself is retained: it
                // is a live generation reference until
                // reacquisition or retirement (spec 3.3).
                mshrs[mk].phase = TXN_PHASE_REPLAY;
                mshrs[mk].protected = true;
                mshrs[mk].mem_id = 0;
                mshrs[mk].crit_mask = 0;
                txn_replay_count = txn_replay_count.wrapping_add(1);
            } else {
                // Reservation intact; a presence, snoop, RAM
                // or victim-copyback conflict defers the
                // decision. The entry remains SETTLE (a
                // protected entry keeps its priority).
                mshrs[mk].phase = TXN_PHASE_SETTLE;
            }
        }

        // R2: retry deferred push upserts for ST_PUSH_PENDING MSHRs.
        let mut mk2 = 0;
        while mk2 < NUM_MSHRS {
            if mshrs[mk2].valid
                && mshrs[mk2].state == ST_PUSH_PENDING
                && mshrs[mk2].push_needed
                && !mshrs[mk2].push_done
                && mshrs[mk2].push_enq_cycle == PUSH_ENQ_NONE
                && !self.snoop_blocked(&snoops, mshrs[mk2].line_addr)
            {
                let la = mshrs[mk2].line_addr;
                let mut ps: Option<usize> = None;
                let mut pk = 0;
                while pk < PUSH_DEPTH {
                    if push_q[pk].valid && push_q[pk].line_addr == la {
                        ps = Some(pk);
                        break;
                    }
                    pk += 1;
                }
                if ps.is_none() {
                    let mut pk2 = 0;
                    while pk2 < PUSH_DEPTH {
                        if !push_q[pk2].valid {
                            ps = Some(pk2);
                            break;
                        }
                        pk2 += 1;
                    }
                }
                if let Some(slot) = ps {
                    if push_q[slot].valid {
                        push_q[slot].line_data = mshrs[mk2].fill_data;
                        push_q[slot].upd_cycle = cyc;
                        push_q[slot].data_ready = true;
                    } else {
                        push_q[slot] = PushEntry {
                            valid: true,
                            line_addr: la,
                            line_data: mshrs[mk2].fill_data,
                            enq_cycle: cyc,
                            upd_cycle: cyc,
                            data_ready: true,
                        };
                    }
                    mshrs[mk2].push_enq_cycle = cyc;
                    // D presence before L1 can accept the push.
                    let r_index = pure::extract_index(la, NUM_SETS);
                    let r_tag = pure::extract_tag(la, idx_bits);
                    let mut rw = 0;
                    while rw < ASSOC {
                        if self.state_valid[pure::cluster_of(r_index, NUM_CLUSTERS)][pure::bank_of(r_index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(r_index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(r_index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][rw] && self.state_tag[pure::cluster_of(r_index, NUM_CLUSTERS)][pure::bank_of(r_index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(r_index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(r_index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][rw] == r_tag {
                            if pres_d_set_count < 4 {
                                pres_d_sets[pres_d_set_count] = SetWay {
                                    index: r_index,
                                    way: rw,
                                };
                                pres_d_set_count = pres_d_set_count.wrapping_add(1);
                            }
                            break;
                        }
                        rw += 1;
                    }
                }
            }
            mk2 += 1;
        }

        // =================================================================
        // PHASE 2b: PTE A/D CAS ENGINE (§3.6) + SERVICE PROGRESS (§§3.6-3.7)
        // =================================================================
        // One shared A/D engine: oldest live entry only. Compare and
        // write happen in this single phase against the freshest
        // PL2-local line, so no local access interleaves; older held
        // writes and a staged same-line merge order first. CHI Unique
        // acquisition / snoop exclusion is the RN-F seam.
        let mut ad_head: Option<usize> = None;
        let mut ai = 0;
        while ai < 2 {
            if ads[ai].valid && !ads[ai].done {
                let better = match ad_head {
                    None => true,
                    Some(h) => ads[ai].accept_cycle < ads[h].accept_cycle,
                };
                if better {
                    ad_head = Some(ai);
                }
            }
            ai += 1;
        }
        // Service-port arbitration (spec 2.2/7.2): each
        // service port reaches only its own cluster; a cluster
        // admits PL2_SERVICE_PORTS_PER_CLUSTER operations per
        // cycle and a write needs its one write-capable port.
        // Rank: aged instruction/MMU/A-D (2) > instruction/
        // MMU/A-D (3) > prefetch (5); age within rank, then
        // rotating source class. A candidate also needs its
        // tag-subbank grant and, when resident, its way/sector
        // data grant. Independent grants proceed together: a
        // blocked candidate does not stop a grantable one.
        let mut ad_allowed = false;
        let mut svc_allowed = [false; 32];
        {
            // Candidate ids: 0 = A/D head, 1..=32 = svc slot+1.
            let mut attempted_svc = [false; 33];
            let mut round = 0usize;
            while round < 33 {
                round += 1;
                let mut pick: Option<usize> = None;
                let mut pick_rank = 99usize;
                let mut pick_age = u64::MAX;
                let mut pick_class = 99usize;
                let mut cand = 0usize;
                while cand < 33 {
                    if !attempted_svc[cand] {
                        let info: Option<(u8, u64)> = if cand == 0 {
                            match ad_head {
                                Some(ah) => Some((0u8, ads[ah].accept_cycle)),
                                None => None,
                            }
                        } else {
                            let sv = svcs[cand - 1];
                            // A service record merged into a
                            // live acquisition -- or a hint
                            // waiting on its own acquisition --
                            // is a waiter, not a new array
                            // operation: it holds no service
                            // port while the fill is
                            // outstanding, so same-cluster
                            // service is not starved by
                            // re-arbitration. It arbitrates
                            // again for its capture grant once
                            // the fill lands (or the entry
                            // retires without installing).
                            let mut merged_wait = false;
                            if sv.valid && (sv.merged_waiting || sv.fill_waiting) {
                                let mut mk = 0;
                                while mk < NUM_MSHRS {
                                    if mshrs[mk].valid
                                        && mshrs[mk].line_addr
                                            == pure::line_addr_of(sv.paddr)
                                        && mshrs[mk].phase < TXN_PHASE_SETTLE
                                        && mshrs[mk].state < ST_FILL_DONE
                                    {
                                        merged_wait = true;
                                        break;
                                    }
                                    mk += 1;
                                }
                            }
                            if sv.valid
                                && !sv.done
                                && !merged_wait
                                && !self.snoop_blocked(
                                    &snoops,
                                    pure::line_addr_of(sv.paddr),
                                )
                            {
                                let class = match sv.kind {
                                    SVC_IC => 1u8,
                                    SVC_MMU_RD => 2u8,
                                    SVC_IPF => 3u8,
                                    _ => 4u8,
                                };
                                Some((class, sv.accept_cycle))
                            } else {
                                None
                            }
                        };
                        if let Some((class, accept)) = info {
                            let is_pf = class >= 3;
                            let aged = !is_pf
                                && cyc.wrapping_sub(accept) as usize >= PL2_AGE_LIMIT;
                            let rank = if aged {
                                2usize
                            } else if is_pf {
                                5usize
                            } else {
                                3usize
                            };
                            let rot = (class as usize + 5 - sched_rr_svc % 5) % 5;
                            let better = pick.is_none()
                                || rank < pick_rank
                                || (rank == pick_rank && accept < pick_age)
                                || (rank == pick_rank
                                    && accept == pick_age
                                    && rot < pick_class);
                            if better {
                                pick = Some(cand);
                                pick_rank = rank;
                                pick_age = accept;
                                pick_class = rot;
                            }
                        }
                    }
                    cand += 1;
                }
                let cand = match pick {
                    Some(v) => v,
                    None => break,
                };
                attempted_svc[cand] = true;
                let (addr, class, write) = if cand == 0 {
                    let ah = ad_head.expect("ad candidate");
                    (ads[ah].paddr, 0usize, true)
                } else {
                    let sv = svcs[cand - 1];
                    let class = match sv.kind {
                        SVC_IC => 1usize,
                        SVC_MMU_RD => 2usize,
                        SVC_IPF => 3usize,
                        _ => 4usize,
                    };
                    (sv.paddr, class, false)
                };
                let la = pure::line_addr_of(addr);
                let index = pure::extract_index(la, NUM_SETS);
                let cluster = pure::sched_cluster_geom(index, NUM_CLUSTERS);
                let tg = pure::extract_tag(la, idx_bits);
                let res_way = self.sched_resident_way(index, tg);
                // Data sectors the operation reads/writes when
                // resident: A/D one PTE word, MMU one word,
                // instruction/prefetch-to-L1 the whole line,
                // prefetch-to-PL2 tag/control only (3.7).
                let sectors = if cand == 0 {
                    pure::sched_span_sectors(pure::byte_offset(addr), 8)
                } else if svcs[cand - 1].kind == SVC_MMU_RD {
                    pure::sched_span_sectors(pure::byte_offset(addr), 8)
                } else if (svcs[cand - 1].kind == SVC_IPF
                    || svcs[cand - 1].kind == SVC_DPF)
                    && svcs[cand - 1].dest == PF_DEST_PL2
                {
                    0
                } else {
                    0xF
                };
                // An aged candidate already reserved its
                // service port, tag and data grants before
                // intake; spend the reservation instead of
                // re-arbitrating against drain/keep/
                // maintenance occupancy.
                let aged_port = if cand == 0 {
                    match ad_head {
                        Some(ah) => aged_ad_port[ah],
                        None => false,
                    }
                } else {
                    aged_svc_port[cand - 1]
                };
                let port_ok = aged_port
                    || self.sched_svc_peek(&sched, cluster, write);
                let aged_ad = cand == 0
                    && match ad_head {
                        Some(ah) => aged_ad_granted[ah],
                        None => false,
                    };
                let tag_ok = aged_port
                    || aged_ad
                    || self.sched_tag_peek(&sched, index, la, write);
                let data_ok = aged_port
                    || match res_way {
                        Some(wy) => self.sched_data_peek(
                            &sched, index, wy, sectors, la, write,
                        ),
                        None => true,
                    };
                if port_ok && tag_ok && data_ok {
                    if !aged_port {
                        let _ = self.sched_svc_claim(&mut sched, cluster, write);
                    }
                    if !aged_port
                        && !self.sched_tag_claim(&mut sched, index, la, write)
                    {
                        sched.onerw_violations =
                            sched.onerw_violations.wrapping_add(1);
                    }
                    if let Some(wy) = res_way {
                        if !aged_port
                            && !self.sched_data_claim(
                                &mut sched, index, wy, sectors, la, write,
                            )
                        {
                            sched.onerw_violations =
                                sched.onerw_violations.wrapping_add(1);
                        }
                    }
                    if cand == 0 {
                        ad_allowed = true;
                    } else {
                        svc_allowed[cand - 1] = true;
                    }
                    sched_rr_svc = (class + 1) % 5;
                } else {
                    sched.svc_deferrals = sched.svc_deferrals.wrapping_add(1);
                }
            }
        }
        if let Some(ah) = if ad_allowed { ad_head } else { None } {
            let ad = ads[ah];
            let la = pure::line_addr_of(ad.paddr);
            let off = pure::byte_offset(ad.paddr);
            if (ad.paddr & 7) != 0 {
                ads[ah].done = true;
                ads[ah].fault = 1;
            } else {
                let mut held_conflict = false;
                if let Some(st) = work_store {
                    if pure::line_addr_of(st.phys_addr) == la
                        && st.memory_type == MEM_TYPE_CACHEABLE
                    {
                        held_conflict = true;
                    }
                }
                if let Some(mg) = arr_merge {
                    let index = pure::extract_index(la, NUM_SETS);
                    let tg = pure::extract_tag(la, idx_bits);
                    if mg.index == index
                        && self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][mg.way]
                        && self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][mg.way] == tg
                    {
                        held_conflict = true;
                    }
                }
                // A snoop past its order point orders before
                // the atomic point: hold with no exclusion and
                // no request presented, then recheck (5.4). A
                // presented upgrade for a lost copy likewise
                // retires before reacquisition (one
                // acquisition per key, 5.1).
                if self.snoop_decided_blocked(&snoops, la) {
                    held_conflict = true;
                }
                {
                    let mut ui = 0;
                    while ui < PL2_PERM_UPG_SLOTS {
                        if perm_upgs[ui].valid
                            && perm_upgs[ui].sent
                            && perm_upgs[ui].line_addr == la
                        {
                            // Resident Shared still needs the
                            // grant; absent/Unique rechecks
                            // after it retires. The shared
                            // branch below presents no second
                            // request for the live slot.
                            let index = pure::extract_index(la, NUM_SETS);
                            let tg = pure::extract_tag(la, idx_bits);
                            let mut resident_shared = false;
                            let mut w = 0;
                            while w < ASSOC {
                                if self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w]
                                    && self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] == tg
                                    && self.state_shared[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w]
                                {
                                    resident_shared = true;
                                }
                                w += 1;
                            }
                            if !resident_shared {
                                held_conflict = true;
                            }
                        }
                        ui += 1;
                    }
                }
                // Shared resident (spec 3.6/5.1): the engine
                // obtains Unique before the atomic point. Hold
                // the CAS (no exclusion taken) behind the same
                // CleanUnique upgrade seam as a local write; a
                // snoop meanwhile proceeds and orders first.
                if !held_conflict {
                    let index = pure::extract_index(la, NUM_SETS);
                    let tg = pure::extract_tag(la, idx_bits);
                    let mut w = 0;
                    while w < ASSOC {
                        if self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] && self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] == tg {
                            let mut shared = self.state_shared[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w];
                            let mut dirty = self.state_dirty[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w];
                            let mut soi = 0;
                            while soi < shared_op_count {
                                let op = shared_ops[soi];
                                if op.index == index && op.way == w && op.tag == tg {
                                    shared = op.shared;
                                    if op.apply_dirty {
                                        dirty = op.dirty;
                                    }
                                }
                                soi += 1;
                            }
                            if shared {
                                held_conflict = true;
                                let mut slot: Option<usize> = None;
                                let mut ui = 0;
                                while ui < PL2_PERM_UPG_SLOTS {
                                    if perm_upgs[ui].valid && perm_upgs[ui].line_addr == la {
                                        slot = Some(ui);
                                        break;
                                    }
                                    if !perm_upgs[ui].valid && slot.is_none() {
                                        slot = Some(ui);
                                    }
                                    ui += 1;
                                }
                                if let Some(ui) = slot {
                                    if !perm_upgs[ui].valid {
                                        perm_upgs[ui] = PermUpgSlot {
                                            valid: true,
                                            line_addr: la,
                                            sent: false,
                                            upgrade_id: next_perm_upg_id,
                                            make_unique: false,
                                        };
                                        next_perm_upg_id = next_perm_upg_id.wrapping_add(1);
                                        if next_perm_upg_id == 0 {
                                            next_perm_upg_id = 1;
                                        }
                                    }
                                    if !perm_upgs[ui].sent
                                        && !self.snoop_blocked(&snoops, la)
                                        && self.perm_upgrade_req.rdy()
                                    {
                                        self.perm_upgrade_req.call(PermUpgradeReq {
                                            space: pure::key_space(la),
                                            line_addr: pure::key_pa(la),
                                            resident_state: if dirty {
                                                CohState::SharedDirty
                                            } else {
                                                CohState::SharedClean
                                            },
                                            upgrade_id: perm_upgs[ui].upgrade_id,
                                            // A PTE update is a
                                            // partial write: it
                                            // needs the retained
                                            // data source, so the
                                            // CleanUnique form
                                            // stands unless a
                                            // coalesced full
                                            // overwrite already
                                            // selected MakeUnique.
                                            make_unique: perm_upgs[ui].make_unique,
                                        });
                                        perm_upgs[ui].sent = true;
                                    }
                                }
                            }
                            break;
                        }
                        w += 1;
                    }
                }
                // Defer while a drain merge is staged: the CAS
                // resident write needs the single merge slot, and
                // reporting success without it would lose the
                // A/D update. Merges are finite, so this retries.
                if !held_conflict && arr_merge.is_none() {
                    let (fresh, cover) = self.fresh_line(
                        la,
                        CACHE_LINE_ZERO,
                        0,
                        &mshrs,
                        &wbs,
                        arr_install,
                        arr_merge,
                        work_store,
                    );
                    // Freshness (3.6 orders older writes): an
                    // undrained store covering the PTE word must
                    // drain before the CAS, else its drain would
                    // overwrite the A/D update after success.
                    let (_, undrained_cover) = {
                        let mut data = fresh;
                        let mut cover = 0u64;
                        if let Some(pr) = self.l1d_undrained_probe.try_call(la) {
                            data = pure::merge_masked(&data, pr.cover, &pr.data);
                            cover |= pr.cover;
                        }
                        if let Some(pr) = self.bridge_undrained_probe.try_call(la) {
                            data = pure::merge_masked(&data, pr.cover, &pr.data);
                            cover |= pr.cover;
                        }
                        (data, cover)
                    };
                    let word_cover = pure::span_mask(off, 8);
                    if cover == u64::MAX && (undrained_cover & word_cover) == 0 {
                        let pte = pure::extract_bytes(&fresh, off, 8);
                        if pte != ad.expected_pte {
                            // Mismatch: no write, walker re-reads.
                            ads[ah].done = true;
                            ads[ah].success = false;
                            ads[ah].fault = 0;
                        } else if ((ad.new_pte ^ ad.expected_pte) & !0xC0u64) != 0 {
                            // Only authorized A/D bits may change.
                            ads[ah].done = true;
                            ads[ah].success = false;
                            ads[ah].fault = 1;
                        } else {
                            let word_mask = pure::span_mask(off, 8);
                            let word_line = pure::scalar_to_line_at(ad.new_pte, off, 8);
                            let index = pure::extract_index(la, NUM_SETS);
                            let tg = pure::extract_tag(la, idx_bits);
                            let mut res_way: Option<usize> = None;
                            let mut w = 0;
                            while w < ASSOC {
                                if self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] && self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] == tg {
                                    res_way = Some(w);
                                    break;
                                }
                                w += 1;
                            }
                            if res_way.is_none() {
                                // Install staged this tick: commit
                                // applies install then merge.
                                if let Some(inst) = arr_install {
                                    if inst.index == index && inst.tag == tg {
                                        res_way = Some(inst.way);
                                    }
                                }
                            }
                            if let Some(rw) = res_way {
                                if arr_merge.is_none() {
                                    arr_merge = Some(ArrMergeOp {
                                        index,
                                        way: rw,
                                        mask: word_mask,
                                        data: word_line,
                                        wseq: next_write_seq,
                                    });
                                    next_write_seq = next_write_seq.wrapping_add(1);
                                }
                            }
                            // Every other authoritative copy takes
                            // the new word in the same atomic step.
                            let mut wk = 0;
                            while wk < NUM_WB {
                                if wbs[wk].valid
                                    && wbs[wk].line_addr == la
                                    && pure::is_copyback_op(wbs[wk].chi_op)
                                {
                                    wbs[wk].line_data = pure::merge_masked(
                                        &wbs[wk].line_data,
                                        word_mask,
                                        &word_line,
                                    );
                                }
                                wk += 1;
                            }
                            let mut mk = 0;
                            while mk < NUM_MSHRS {
                                if mshrs[mk].valid && mshrs[mk].line_addr == la {
                                    if mshrs[mk].state >= ST_FILL_DONE {
                                        mshrs[mk].fill_data = pure::merge_masked(
                                            &mshrs[mk].fill_data,
                                            word_mask,
                                            &word_line,
                                        );
                                    }
                                    let mut j = 0;
                                    while j < mshrs[mk].num_waiters && j < MAX_W {
                                        let wt = &mut mshrs[mk].waiters[j];
                                        if !wt.is_load && wt.drain_mask != 0 {
                                            wt.line_data = pure::merge_masked(
                                                &wt.line_data,
                                                word_mask,
                                                &word_line,
                                            );
                                            wt.drain_mask |= word_mask;
                                        }
                                        j += 1;
                                    }
                                }
                                mk += 1;
                            }
                            self.patch_consumers(
                                la,
                                &word_line,
                                word_mask,
                                &mut toks,
                                &mut push_q,
                                &mut mshrs,
                                &mut svcs,
                            );
                            // Refresh a possible L1D copy with the
                            // post-CAS line; if the push path is full
                            // the stale-copy withdrawal is the
                            // inclusive-peer seam (ADR-0007).
                            let new_line = pure::merge_masked(&fresh, word_mask, &word_line);
                            if !self.snoop_blocked(&snoops, la) {
                                if let Some(rw) = res_way {
                                    if pres_d_set_count < 4 {
                                        pres_d_sets[pres_d_set_count] = SetWay { index, way: rw };
                                        pres_d_set_count = pres_d_set_count.wrapping_add(1);
                                    }
                                }
                            }
                            let mut ps: Option<usize> = None;
                            let mut pk = 0;
                            while pk < PUSH_DEPTH {
                                if push_q[pk].valid && push_q[pk].line_addr == la {
                                    ps = Some(pk);
                                    break;
                                }
                                pk += 1;
                            }
                            if ps.is_none() {
                                let mut pk2 = 0;
                                while pk2 < PUSH_DEPTH {
                                    if !push_q[pk2].valid {
                                        ps = Some(pk2);
                                        break;
                                    }
                                    pk2 += 1;
                                }
                            }
                            if let Some(slot) = ps {
                                if push_q[slot].valid {
                                    push_q[slot].line_data = new_line;
                                    push_q[slot].upd_cycle = cyc;
                                    push_q[slot].data_ready = true;
                                } else {
                                    push_q[slot] = PushEntry {
                                        valid: true,
                                        line_addr: la,
                                        line_data: new_line,
                                        enq_cycle: cyc,
                                        upd_cycle: cyc,
                                        data_ready: true,
                                    };
                                }
                            }
                            ads[ah].done = true;
                            ads[ah].success = true;
                            ads[ah].fault = 0;
                        }
                    } else if cover == u64::MAX {
                        // Undrained PTE-word store: wait for its
                        // drain; the line is already resident.
                    } else {
                        // Acquire the line through the shared fill
                        // path (Unique permission is the CHI seam).
                        let mut mshr_same: Option<usize> = None;
                        let mut mk = 0;
                        while mk < NUM_MSHRS {
                            if mshrs[mk].valid && mshrs[mk].line_addr == la {
                                mshr_same = Some(mk);
                                break;
                            }
                            mk += 1;
                        }
                        match mshr_same {
                            Some(mk) => {
                                if mshrs[mk].fault != 0 && mshrs[mk].phase == TXN_PHASE_RETIRE {
                                    ads[ah].done = true;
                                    ads[ah].fault = 1;
                                } else if mshrs[mk].pf_kind != 0 {
                                    // Walker demand promotes the
                                    // hint acquisition (3.3); the
                                    // retained A/D record is its
                                    // waiter, no second entry.
                                    mshrs[mk].pf_promoted = true;
                                }
                            }
                            None => {
                                // Demand-reserve admission
                                // (2.3); refused, the A/D
                                // record is retained.
                                let mut free_n = 0usize;
                                let mut demand_occ = 0usize;
                                let mut write_occ = 0usize;
                                let mut fj = 0;
                                while fj < NUM_MSHRS {
                                    if !mshrs[fj].valid {
                                        free_n = free_n.wrapping_add(1);
                                    } else if mshrs[fj].access_class == CLS_STORE {
                                        write_occ = write_occ.wrapping_add(1);
                                    } else if mshrs[fj].pf_kind == 0 || mshrs[fj].pf_promoted {
                                        demand_occ = demand_occ.wrapping_add(1);
                                    }
                                    fj += 1;
                                }
                                if pure::alloc_admitted(
                                    ALLOC_DEMAND,
                                    free_n,
                                    demand_occ,
                                    write_occ,
                                    NUM_MSHRS,
                                ) {
                                    let mut fj2 = 0;
                                    while fj2 < NUM_MSHRS {
                                        if !mshrs[fj2].valid {
                                            let mut e = pure::mshr_entry_empty::<MAX_W>();
                                            e.valid = true;
                                            e.state = ST_ALLOCATED;
                                            e.phase = TXN_PHASE_SELECT;
                                            e.line_addr = la;
                                            e.index = pure::extract_index(la, NUM_SETS);
                                            e.tag = pure::extract_tag(la, idx_bits);
                                            e.access_class = CLS_LOAD;
                                            mshrs[fj2] = e;
                                            break;
                                        }
                                        fj2 += 1;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // Service progress: capture fresh, merge with a live
        // acquisition (the retained service record is the
        // waiter), or allocate one under reserve admission
        // (spec 2.3: hints only in the shared remainder, demand
        // never in WriteReserve).
        let mut si = 0;
        while si < 32 {
            if svcs[si].valid
                && !svcs[si].done
                && svc_allowed[si]
                && !self.snoop_blocked(&snoops, pure::line_addr_of(svcs[si].paddr))
            {
                let sv = svcs[si];
                let la = pure::line_addr_of(sv.paddr);
                let is_pf = sv.kind == SVC_IPF || sv.kind == SVC_DPF;
                let mut suppressed = false;
                let mut sqi = 0;
                while sqi < suppressed_count {
                    if suppressed_lines[sqi] == la {
                        suppressed = true;
                    }
                    sqi += 1;
                }
                if is_pf && suppressed {
                    self.pf_fb_enqueue(&mut pf_fb, sv.kind == SVC_IPF, sv.source_id, PF_EV_DROPPED);
                    svcs[si] = SVC_ENTRY_EMPTY;
                } else {
                    let (fresh, cover) = self.fresh_line(
                        la,
                        CACHE_LINE_ZERO,
                        0,
                        &mshrs,
                        &wbs,
                        arr_install,
                        arr_merge,
                        work_store,
                    );
                    // Resident/install way, for PL2-destination tags
                    // and demand-use feedback.
                    let index = pure::extract_index(la, NUM_SETS);
                    let tg = pure::extract_tag(la, idx_bits);
                    let mut res_way: Option<usize> = None;
                    let mut w = 0;
                    while w < ASSOC {
                        if self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] && self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] == tg {
                            res_way = Some(w);
                            break;
                        }
                        w += 1;
                    }
                    if res_way.is_none() {
                        if let Some(inst) = arr_install {
                            if inst.index == index && inst.tag == tg {
                                res_way = Some(inst.way);
                            }
                        }
                    }
                    if cover == u64::MAX && !(is_pf && sv.dest == PF_DEST_PL2 && res_way.is_none())
                    {
                        if is_pf {
                            // Promotion: a demand coalesced into the
                            // hint acquisition before its return.
                            let mut promoted = false;
                            let mut mk = 0;
                            while mk < NUM_MSHRS {
                                if mshrs[mk].valid
                                    && mshrs[mk].line_addr == la
                                    && mshrs[mk].pf_kind != 0
                                    && mshrs[mk].pf_promoted
                                {
                                    promoted = true;
                                    break;
                                }
                                mk += 1;
                            }
                            if promoted || sv.merged_waiting {
                                self.pf_fb_enqueue(
                                    &mut pf_fb,
                                    sv.kind == SVC_IPF,
                                    sv.source_id,
                                    PF_EV_LATE,
                                );
                                svcs[si] = SVC_ENTRY_EMPTY;
                            } else if sv.dest == PF_DEST_PL2 {
                                if let Some(rw) = res_way {
                                    if self.state_pf_tag_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][rw] {
                                        self.pf_fb_enqueue(
                                            &mut pf_fb,
                                            sv.kind == SVC_IPF,
                                            sv.source_id,
                                            PF_EV_DROPPED,
                                        );
                                    } else if pf_tag_set_count < 4 {
                                        pf_tag_sets[pf_tag_set_count] = PfTagOp {
                                            index,
                                            way: rw,
                                            src: sv.source_id,
                                            is_ipf: sv.kind == SVC_IPF,
                                        };
                                        pf_tag_set_count = pf_tag_set_count.wrapping_add(1);
                                    }
                                }
                                svcs[si] = SVC_ENTRY_EMPTY;
                            } else if sv.dest == PF_DEST_L1D {
                                let mut ps: Option<usize> = None;
                                let mut pk = 0;
                                while pk < PUSH_DEPTH {
                                    if push_q[pk].valid && push_q[pk].line_addr == la {
                                        ps = Some(pk);
                                        break;
                                    }
                                    pk += 1;
                                }
                                if ps.is_none() {
                                    let mut pk2 = 0;
                                    while pk2 < PUSH_DEPTH {
                                        if !push_q[pk2].valid {
                                            ps = Some(pk2);
                                            break;
                                        }
                                        pk2 += 1;
                                    }
                                }
                                match ps {
                                    Some(slot) => {
                                        if push_q[slot].valid {
                                            push_q[slot].line_data = fresh;
                                            push_q[slot].upd_cycle = cyc;
                                            push_q[slot].data_ready = true;
                                        } else {
                                            push_q[slot] = PushEntry {
                                                valid: true,
                                                line_addr: la,
                                                line_data: fresh,
                                                enq_cycle: cyc,
                                                upd_cycle: cyc,
                                                data_ready: true,
                                            };
                                        }
                                        if let Some(rw) = res_way {
                                            if pres_d_set_count < 4 {
                                                pres_d_sets[pres_d_set_count] =
                                                    SetWay { index, way: rw };
                                                pres_d_set_count = pres_d_set_count.wrapping_add(1);
                                            }
                                        }
                                        self.pf_fb_enqueue(
                                            &mut pf_fb,
                                            sv.kind == SVC_IPF,
                                            sv.source_id,
                                            PF_EV_DELIVERED,
                                        );
                                    }
                                    None => {
                                        // Push path lacks capacity: omit
                                        // the speculative copy (§3.7).
                                        self.pf_fb_enqueue(
                                            &mut pf_fb,
                                            sv.kind == SVC_IPF,
                                            sv.source_id,
                                            PF_EV_DROPPED,
                                        );
                                    }
                                }
                                svcs[si] = SVC_ENTRY_EMPTY;
                            } else {
                                // ICache destination: retain for the
                                // epoch-qualified push emission. I
                                // presence is set at capture, before
                                // the copy can be accepted (2.4).
                                if let Some(rw) = res_way {
                                    if pres_i_set_count < 4 {
                                        pres_i_sets[pres_i_set_count] = SetWay { index, way: rw };
                                        pres_i_set_count = pres_i_set_count.wrapping_add(1);
                                    }
                                }
                                svcs[si].done = true;
                                svcs[si].data = fresh;
                                svcs[si].fault = 0;
                            }
                        } else {
                            if let Some(rw) = res_way {
                                if self.state_pf_tag_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][rw] && pf_tag_clear_count < 4 {
                                    self.pf_fb_enqueue(
                                        &mut pf_fb,
                                        self.state_pf_tag_ipf[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][rw],
                                        self.state_pf_tag_src[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][rw],
                                        PF_EV_USEFUL,
                                    );
                                    pf_tag_clears[pf_tag_clear_count] = SetWay { index, way: rw };
                                    pf_tag_clear_count = pf_tag_clear_count.wrapping_add(1);
                                }
                            }
                            if sv.kind == SVC_IC {
                                if let Some(rw) = res_way {
                                    if pres_i_set_count < 4 {
                                        pres_i_sets[pres_i_set_count] = SetWay { index, way: rw };
                                        pres_i_set_count = pres_i_set_count.wrapping_add(1);
                                    }
                                }
                            }
                            svcs[si].done = true;
                            svcs[si].data = fresh;
                            svcs[si].fault = 0;
                        }
                    } else if cover == u64::MAX && is_pf && sv.dest == PF_DEST_PL2 {
                        // Line only in WB/fill transit: wait for the
                        // install to name a way, unless a WB owns it
                        // (evicted; the hint's purpose is gone).
                        let mut wb_owns = false;
                        let mut wk = 0;
                        while wk < NUM_WB {
                            if wbs[wk].valid
                                && wbs[wk].line_addr == la
                                && pure::is_copyback_op(wbs[wk].chi_op)
                            {
                                wb_owns = true;
                                break;
                            }
                            wk += 1;
                        }
                        if wb_owns {
                            self.pf_fb_enqueue(
                                &mut pf_fb,
                                sv.kind == SVC_IPF,
                                sv.source_id,
                                PF_EV_DROPPED,
                            );
                            svcs[si] = SVC_ENTRY_EMPTY;
                        }
                    } else {
                        let mut mshr_same: Option<usize> = None;
                        let mut mk = 0;
                        while mk < NUM_MSHRS {
                            if mshrs[mk].valid && mshrs[mk].line_addr == la {
                                mshr_same = Some(mk);
                                break;
                            }
                            mk += 1;
                        }
                        match mshr_same {
                            Some(mk) => {
                                if mshrs[mk].fault != 0 && mshrs[mk].phase == TXN_PHASE_RETIRE {
                                    if is_pf {
                                        // Suppress the speculative
                                        // fill on error (§3.7).
                                        self.pf_fb_enqueue(
                                            &mut pf_fb,
                                            sv.kind == SVC_IPF,
                                            sv.source_id,
                                            PF_EV_DROPPED,
                                        );
                                        svcs[si] = SVC_ENTRY_EMPTY;
                                    } else {
                                        svcs[si].done = true;
                                        svcs[si].fault = 1;
                                        svcs[si].data = CACHE_LINE_ZERO;
                                    }
                                } else if is_pf && mshrs[mk].pf_kind == 0 {
                                    // Hint behind a demand or
                                    // store acquisition: merged,
                                    // late sample (3.7).
                                    svcs[si].merged_waiting = true;
                                } else if is_pf {
                                    // Hint behind a hint
                                    // acquisition (spec 2.2/3.7):
                                    // its own acquisition makes
                                    // the retained record a
                                    // waiter on that fill, so it
                                    // holds no service port and
                                    // does not re-arbitrate (and
                                    // starve same-cluster hints)
                                    // every cycle while the fill
                                    // is outstanding; it
                                    // arbitrates once for the
                                    // capture grant when the
                                    // fill lands, and capture
                                    // delivers normally. A
                                    // different hint's acquisition
                                    // is a redundant duplicate:
                                    // merged, late sample.
                                    let own = mshrs[mk].pf_src == sv.source_id
                                        && ((sv.kind == SVC_IPF
                                            && mshrs[mk].pf_kind == 1)
                                            || (sv.kind == SVC_DPF
                                                && mshrs[mk].pf_kind == 2));
                                    if own {
                                        svcs[si].fill_waiting = true;
                                    } else {
                                        svcs[si].merged_waiting = true;
                                    }
                                } else if !is_pf {
                                    // ICache/MMU merged into the
                                    // live acquisition (promoting
                                    // it when it is a hint): the
                                    // retained record is the
                                    // waiter and needs no further
                                    // service grant until the fill
                                    // lands.
                                    if mshrs[mk].pf_kind != 0 {
                                        mshrs[mk].pf_promoted = true;
                                    }
                                    svcs[si].merged_waiting = true;
                                }
                            }
                            None => {
                                let mut free_n = 0usize;
                                let mut demand_occ = 0usize;
                                let mut write_occ = 0usize;
                                let mut fj = 0;
                                while fj < NUM_MSHRS {
                                    if !mshrs[fj].valid {
                                        free_n = free_n.wrapping_add(1);
                                    } else if mshrs[fj].access_class == CLS_STORE {
                                        write_occ = write_occ.wrapping_add(1);
                                    } else if mshrs[fj].pf_kind == 0 || mshrs[fj].pf_promoted {
                                        demand_occ = demand_occ.wrapping_add(1);
                                    }
                                    fj += 1;
                                }
                                let admitted = pure::alloc_admitted(
                                    if is_pf { ALLOC_PREFETCH } else { ALLOC_DEMAND },
                                    free_n,
                                    demand_occ,
                                    write_occ,
                                    NUM_MSHRS,
                                );
                                if is_pf && !admitted {
                                    // Hints use only the shared
                                    // remainder (spec 2.3).
                                    self.pf_fb_enqueue(
                                        &mut pf_fb,
                                        sv.kind == SVC_IPF,
                                        sv.source_id,
                                        PF_EV_DROPPED,
                                    );
                                    svcs[si] = SVC_ENTRY_EMPTY;
                                } else if admitted {
                                    let mut fj2 = 0;
                                    while fj2 < NUM_MSHRS {
                                        if !mshrs[fj2].valid {
                                            let mut e = pure::mshr_entry_empty::<MAX_W>();
                                            e.valid = true;
                                            e.state = ST_ALLOCATED;
                                            e.phase = TXN_PHASE_SELECT;
                                            e.line_addr = la;
                                            e.index = index;
                                            e.tag = tg;
                                            e.access_class = CLS_LOAD;
                                            if is_pf {
                                                e.pf_kind = if sv.kind == SVC_IPF { 1 } else { 2 };
                                                e.pf_src = sv.source_id;
                                            }
                                            mshrs[fj2] = e;
                                            break;
                                        }
                                        fj2 += 1;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            si += 1;
        }

        // =================================================================
        // PHASE 3: MEMPORT ARBITRATION (§3.10: WB prio else 3-way RR)
        // =================================================================
        let mut wb_occ = 0usize;
        let mut wb_first: Option<usize> = None;
        let mut wi = 0;
        while wi < NUM_WB {
            if wbs[wi].valid {
                wb_occ = wb_occ.wrapping_add(1);
                if !wbs[wi].issued && wb_first.is_none() {
                    let mut busy = false;
                    let mut mk = 0;
                    while mk < NUM_MSHRS {
                        if mshrs[mk].valid
                            && mshrs[mk].phase == TXN_PHASE_ACTIVE
                            && mshrs[mk].line_addr == wbs[wi].line_addr
                        {
                            busy = true;
                            break;
                        }
                        mk += 1;
                    }
                    if !busy {
                        wb_first = Some(wi);
                    }
                }
            }
            wi += 1;
        }

        // READY revalidation (spec 3.10): a stored READY
        // entry whose section 3.3 precondition was lost
        // while its send was withheld -- a same-line
        // writeback appeared, a duplicate entry exists, or
        // no way is reservable any more (an ordinary
        // allocation took the way; a hint cannot revoke a
        // demand reservation) -- returns to SELECT before
        // arbitration. The probe is silent: selection below
        // accounts the wrap drain exactly as before.
        {
            let mut ri = 0;
            while ri < NUM_MSHRS {
                if mshrs[ri].valid && mshrs[ri].phase == TXN_PHASE_READY {
                    let la = mshrs[ri].line_addr;
                    let mut same = 0usize;
                    let mut mk = 0;
                    while mk < NUM_MSHRS {
                        if mshrs[mk].valid && mshrs[mk].line_addr == la {
                            same = same.wrapping_add(1);
                        }
                        mk += 1;
                    }
                    let mut wb_blk = false;
                    let mut wj = 0;
                    while wj < NUM_WB {
                        if wbs[wj].valid && wbs[wj].line_addr == la {
                            wb_blk = true;
                            break;
                        }
                        wj += 1;
                    }
                    let mut permitted = same <= 1 && !wb_blk;
                    if permitted {
                        let probe = self.try_acquire_resv(
                            &mut resvs,
                            &mut mshrs,
                            &wbs,
                            ri,
                            idx_bits,
                            a_lvls,
                            true,
                            None,
                            true,
                        );
                        permitted = probe == 1 || probe == 2;
                    }
                    if !permitted {
                        mshrs[ri].phase = TXN_PHASE_SELECT;
                    }
                }
                ri += 1;
            }
        }

        // Demand/service fills issue before hint fills (spec 2.2
        // rank 3 vs rank 5); a hint never delays a demand
        // acquisition, and a promoted hint issues at demand rank
        // (3.3: promotion before the next arbitration). The
        // candidate set is the stored SELECT/READY entries
        // with no fill landed; a protected SELECT securing
        // its install way never reissues.
        let mut fill_first: Option<usize> = None;
        let mut fill_pass = 0usize;
        while fill_pass < 2 && fill_first.is_none() {
            let mut fi = 0;
            while fi < NUM_MSHRS {
                if mshrs[fi].valid
                    && (mshrs[fi].phase == TXN_PHASE_SELECT
                        || mshrs[fi].phase == TXN_PHASE_READY)
                    && mshrs[fi].state == ST_ALLOCATED
                    && fill_first.is_none()
                    && ((fill_pass == 0
                        && (mshrs[fi].pf_kind == 0 || mshrs[fi].pf_promoted))
                        || (fill_pass == 1
                            && mshrs[fi].pf_kind != 0
                            && !mshrs[fi].pf_promoted))
                {
                    let la = mshrs[fi].line_addr;
                    // I5: wait if another MSHR already tracks this line.
                    let mut same = 0usize;
                    let mut mk = 0;
                    while mk < NUM_MSHRS {
                        if mshrs[mk].valid && mshrs[mk].line_addr == la {
                            same = same.wrapping_add(1);
                        }
                        mk += 1;
                    }
                    // I6: WB-before-FILL per line.
                    let mut wb_blk = false;
                    let mut wj = 0;
                    while wj < NUM_WB {
                        if wbs[wj].valid && wbs[wj].line_addr == la {
                            wb_blk = true;
                            break;
                        }
                        wj += 1;
                    }
                    if same <= 1 && !wb_blk {
                        // Before an allocating read leaves
                        // PL2 it acquires a reserved way
                        // (3.3): selection probes
                        // reservability without mutating, so
                        // a fill with no eligible way (or
                        // held by the generation wrap drain)
                        // waits while other sets proceed; a
                        // demand that can revoke an
                        // unpromoted prefetch reservation is
                        // reservable. The issue grant below
                        // performs the acquisition.
                        let probe = self.try_acquire_resv(
                            &mut resvs,
                            &mut mshrs,
                            &wbs,
                            fi,
                            idx_bits,
                            a_lvls,
                            true,
                            None,
                            true,
                        );
                        if probe == 1 || probe == 2 {
                            fill_first = Some(fi);
                        } else if probe == 3 {
                            resv_wrap_drain_count =
                                resv_wrap_drain_count.wrapping_add(1);
                        }
                    }
                }
                fi += 1;
            }
            fill_pass += 1;
        }
        // SELECT->READY: the selected entry is the one
        // section 3.3 permits to issue this cycle. If the
        // send grant below is withheld (memport arbitration,
        // sink backpressure, no free identity) READY is the
        // stored phase; if the send completes the entry runs
        // SELECT->READY->ACTIVE within this cycle and no
        // deferral is added to the uncontested path.
        if let Some(fs) = fill_first {
            if mshrs[fs].phase == TXN_PHASE_SELECT {
                mshrs[fs].phase = TXN_PHASE_READY;
                txn_ready_count = txn_ready_count.wrapping_add(1);
            }
        }

        // §6.2 scheduler: oldest ready NC slot per hart, with
        // fair rotation across harts. Gates, in order: successor
        // of a live order cut, same-endpoint issue order and
        // ordered-stream completion, byte-overlap with an older
        // active operation, strong-IO cross-endpoint order.
        // Hart order position (`tid`, `order`) decides
        // predecessor/successor and same-hart age when both
        // sides carry it; accept sequence remains only the
        // cross-hart physical-order tiebreak and the fallback
        // for unordered (order = 0) offers. A receipt/DBID
        // distinction does not exist on the flat memory port, so
        // ordered streams wait for completion (conservative
        // Endpoint Order; the CHI adapter seam owns ReadReceipt).
        let mut nc_ready = [false; NUM_NC];
        let mut ni = 0;
        while ni < NUM_NC {
            let cand = ncs[ni];
            if cand.valid && !cand.issued && !cand.done {
                let mut blocked = false;
                let mut oi = 0;
                while oi < NUM_ORDER {
                    let ord = orders[oi];
                    let successor = cand.tid == ord.tid
                        && if cand.order != 0 && ord.cut != 0 {
                            cand.order > ord.cut
                        } else {
                            cand.seq >= ord.nc_cut_seq
                        };
                    if ord.valid
                        && successor
                        && (ord.succ & pure::order_class_of(cand.memory_type)) != 0
                    {
                        blocked = true;
                        break;
                    }
                    oi += 1;
                }
                let mut oj = 0;
                while oj < NUM_NC && !blocked {
                    let old = ncs[oj];
                    let older = if oj != ni && old.valid && !old.done {
                        if old.tid == cand.tid && old.order != 0 && cand.order != 0 {
                            old.order < cand.order
                        } else {
                            old.seq < cand.seq
                        }
                    } else {
                        false
                    };
                    if older {
                        if old.endpoint == cand.endpoint
                            && (old.chi_order == CHI_ORDER_ENDPOINT
                                || cand.chi_order == CHI_ORDER_ENDPOINT)
                        {
                            blocked = true;
                        }
                        if !blocked
                            && old.span_lo < cand.span_hi
                            && cand.span_lo < old.span_hi
                            && (!old.is_load || !cand.is_load || old.excl || cand.excl)
                        {
                            blocked = true;
                        }
                        if !blocked
                            && old.tid == cand.tid
                            && old.endpoint != cand.endpoint
                            && pure::mem_type_strong_io(old.memory_type)
                            && pure::mem_type_strong_io(cand.memory_type)
                        {
                            blocked = true;
                        }
                        // A barrier store orders after every older
                        // same-hart NC operation (§6.2/6.3).
                        if !blocked && cand.barrier && old.tid == cand.tid {
                            blocked = true;
                        }
                    }
                    oj += 1;
                }
                nc_ready[ni] = !blocked;
            }
            ni += 1;
        }
        // Fair rotation: scan harts starting at the cursor;
        // the first hart with a ready slot contributes its
        // oldest ready slot (order position, then accept seq).
        let mut nc_first: Option<usize> = None;
        {
            let mut max_tid = 0usize;
            let mut i = 0;
            while i < NUM_NC {
                if nc_ready[i] && ncs[i].tid > max_tid {
                    max_tid = ncs[i].tid;
                }
                i += 1;
            }
            let span = max_tid.wrapping_add(1);
            let mut step = 0;
            while step < span && nc_first.is_none() {
                let hart = self.state_nc_rr_tid.wrapping_add(step) % span;
                let mut best: Option<usize> = None;
                let mut i = 0;
                while i < NUM_NC {
                    if nc_ready[i] && ncs[i].tid == hart {
                        let better = match best {
                            None => true,
                            Some(b) => {
                                (ncs[i].order, ncs[i].seq) < (ncs[b].order, ncs[b].seq)
                            }
                        };
                        if better {
                            best = Some(i);
                        }
                    }
                    i += 1;
                }
                nc_first = best;
                step += 1;
            }
        }
        let mut next_nc_rr_tid = self.state_nc_rr_tid;

        let mut chosen: Option<usize> = None; // 0=WB, 1=FILL, 2=NCIO
        if wb_first.is_some() && wb_occ >= wb_prio_thr {
            chosen = Some(0);
        } else {
            let mut step = 0;
            while step < 3 {
                let cls = self.state_rr_ptr.wrapping_add(step) % 3;
                if cls == 0 && wb_first.is_some() {
                    chosen = Some(0);
                    break;
                } else if cls == 1 && fill_first.is_some() {
                    chosen = Some(1);
                    break;
                } else if cls == 2 && nc_first.is_some() {
                    chosen = Some(2);
                    break;
                }
                step += 1;
            }
        }

        let mut next_mem_id = self.state_mem_id_alloc;
        let mut next_rr_ptr = self.state_rr_ptr;

        if let Some(cls) = chosen {
            // Allocate an ID that no outstanding request holds. The ID
            // cycle can wrap past a long-lived request (and, for some
            // parameter sets, is smaller than the entry pool), so a blind
            // counter would alias a live ID and misroute its response.
            // If every ID in the cycle is live, stall issue this cycle;
            // an outstanding response frees an ID.
            let mut free_id: Option<u16> = None;
            let mut probe = 0u32;
            while probe <= id_mask as u32 {
                let cand = self.state_mem_id_alloc.wrapping_add(probe as u16) & id_mask;
                let mut in_use = false;
                let mut mk = 0;
                while mk < NUM_MSHRS {
                    if mshrs[mk].valid
                        && mshrs[mk].phase == TXN_PHASE_ACTIVE
                        && mshrs[mk].mem_id == cand
                    {
                        in_use = true;
                        break;
                    }
                    mk += 1;
                }
                let mut wk = 0;
                while !in_use && wk < NUM_WB {
                    if wbs[wk].valid && wbs[wk].issued && wbs[wk].mem_id == cand {
                        in_use = true;
                        break;
                    }
                    wk += 1;
                }
                let mut nk = 0;
                while !in_use && nk < NUM_NC {
                    if ncs[nk].valid && ncs[nk].issued && !ncs[nk].done && ncs[nk].mem_id == cand {
                        in_use = true;
                        break;
                    }
                    nk += 1;
                }
                if !in_use {
                    free_id = Some(cand);
                    break;
                }
                probe = probe.wrapping_add(1);
            }
            // Issue sink by elaboration config: the CHI wire
            // seam in the composed CPU, the legacy memory
            // port standalone. Backpressure at the sink holds
            // the chosen class; nothing issues partially.
            let issue_ready = if self.chi_demand_wire {
                self.chi_txn_req.rdy()
            } else {
                self.pl2_mem_req.rdy()
            };
            // A device/exclusive NC span with no single legal
            // CHI form faults before any side effect (6.1:
            // one exact transaction, never partitioned or
            // widened). Normal NC partitions below.
            let mut nc_wire_fault = false;
            if self.chi_demand_wire && cls == 2 {
                if let Some(ns) = nc_first {
                    let nc = ncs[ns];
                    if (nc.chi_device || nc.excl) && !nc.seq_beat {
                        let (span_addr, span_size) = if nc.use_bank_map {
                            let info = pure::nc_beat_info(&nc.bank_map);
                            let lo = ((info >> 8) & 0xFF) as usize;
                            let hi = ((info >> 16) & 0xFF) as usize;
                            (
                                pure::line_addr_of(nc.phys_addr).wrapping_add(lo as u64),
                                hi.wrapping_sub(lo).wrapping_add(1),
                            )
                        } else {
                            (nc.phys_addr, nc.size as usize)
                        };
                        if (span_size == 0 || span_size & (span_size - 1) != 0)
                            || span_size > CACHE_BLK_SIZE
                            || (span_addr & 63) as usize + span_size > CACHE_BLK_SIZE
                        {
                            nc_wire_fault = true;
                            next_nc_rr_tid = ncs[ns].tid.wrapping_add(1);
                            ncs[ns].done = true;
                            ncs[ns].ready_cycle = cyc;
                            ncs[ns].resp_error = true;
                            ncs[ns].resp_exok = false;
                            next_rr_ptr = cls.wrapping_add(1) % 3;
                        }
                    }
                }
            }
            // Issue grant acquisition (3.3): the reserved
            // way is acquired in this grant, before the
            // allocating read leaves PL2 on either port.
            // Selection probed reservability, so failure
            // here is only a same-tick state change; the
            // fill then waits without consuming an ID or
            // the arbitration turn.
            let mut fill_acquired = true;
            if cls == 1 && !nc_wire_fault && issue_ready && free_id.is_some() {
                if let Some(fs) = fill_first {
                    let acq = self.try_acquire_resv(
                        &mut resvs,
                        &mut mshrs,
                        &wbs,
                        fs,
                        idx_bits,
                        a_lvls,
                        false,
                        None,
                        true,
                    );
                    if acq == 1 || acq == 2 {
                        resv_acquire_count = resv_acquire_count.wrapping_add(1);
                        if acq == 2 {
                            resv_revoke_count = resv_revoke_count.wrapping_add(1);
                        }
                    } else {
                        if acq == 3 {
                            resv_wrap_drain_count =
                                resv_wrap_drain_count.wrapping_add(1);
                        }
                        fill_acquired = false;
                        // The grant-time acquisition failed:
                        // READY lost its precondition and
                        // returns to SELECT without a send.
                        mshrs[fs].phase = TXN_PHASE_SELECT;
                    }
                }
            }
            if fill_acquired && !nc_wire_fault && issue_ready && free_id.is_some() {
                let mid = match free_id {
                    Some(v) => v,
                    None => 0,
                };
                next_mem_id = mid.wrapping_add(1) & id_mask;
                next_rr_ptr = cls.wrapping_add(1) % 3;
                if cls == 2 {
                    if let Some(ns) = nc_first {
                        next_nc_rr_tid = ncs[ns].tid.wrapping_add(1);
                    }
                }
                if cls == 0 {
                    if let Some(ws) = wb_first {
                        if self.chi_demand_wire {
                            self.chi_txn_req.call(WireTxnReq {
                                space: pure::key_space(wbs[ws].line_addr),
                                op: wbs[ws].chi_op,
                                line_addr: pure::key_pa(wbs[ws].line_addr),
                                data: wbs[ws].line_data,
                                exp_comp_ack: false,
                                qos: 0,
                                upgrade_id: 0,
                                owner_id: mid,
                                owner_valid: true,
                                size: CACHE_BLK_SIZE as u8,
                                order: CHI_ORDER_NONE,
                                mem_attr: 0,
                                excl: false,
                                tgt_node: 0,
                                tgt_valid: false,
                            });
                        } else {
                            self.pl2_mem_req.call(PL2MemReq {
                                space: pure::key_space(wbs[ws].line_addr),
                                paddr: pure::key_pa(wbs[ws].line_addr),
                                size: CACHE_BLK_SIZE as u8,
                                is_write: true,
                                access_class: MEM_ACCESS_STORE,
                                data: wbs[ws].line_data,
                                id: mid,
                                memory_type: MEM_TYPE_CACHEABLE,
                                excl: false,
                                chi_order: CHI_ORDER_NONE,
                                chi_device: false,
                                endpoint: 0,
                            });
                        }
                        wbs[ws].issued = true;
                        wbs[ws].mem_id = mid;
                        wbs[ws].release_phase = VICTIM_RELEASE_COPYBACK;
                    }
                } else if cls == 1 {
                    if let Some(fs) = fill_first {
                        // PMA class of the originating access: a
                        // merged acquisition carries the strictest
                        // live demand class for the line (fetch
                        // over walker over data); a store-merge
                        // fill is a store-class read.
                        let mut access_class = if mshrs[fs].access_class == CLS_STORE {
                            MEM_ACCESS_STORE
                        } else if mshrs[fs].pf_kind == 1 {
                            MEM_ACCESS_FETCH
                        } else {
                            MEM_ACCESS_DATA
                        };
                        let mut svi = 0;
                        while svi < 32 {
                            let sv = svcs[svi];
                            if sv.valid && pure::line_addr_of(sv.paddr) == mshrs[fs].line_addr {
                                if sv.kind == SVC_IC || sv.kind == SVC_IPF {
                                    access_class = MEM_ACCESS_FETCH;
                                } else if sv.kind == SVC_MMU_RD && access_class != MEM_ACCESS_FETCH
                                {
                                    access_class = MEM_ACCESS_WALKER;
                                }
                            }
                            svi += 1;
                        }
                        let mut adi = 0;
                        while adi < 2 {
                            if ads[adi].valid
                                && pure::line_addr_of(ads[adi].paddr) == mshrs[fs].line_addr
                                && access_class != MEM_ACCESS_FETCH
                            {
                                access_class = MEM_ACCESS_WALKER;
                            }
                            adi += 1;
                        }
                        if self.chi_demand_wire {
                            // Store-merge acquisition needs
                            // Unique: with data (ReadUnique)
                            // for a partial overwrite, without
                            // data (MakeUnique) when the held
                            // waiter payloads cover every byte
                            // (full overwrite, spec 5.1; the
                            // selection rechecks the mask union
                            // at issue). Demand/service/
                            // prefetch read is ReadClean. The
                            // returned state, not this opcode,
                            // installs permission: a Shared
                            // return installs SharedDirty with
                            // the held bytes preserved, an
                            // error/Invalid return faults the
                            // merge with no install.
                            let mut cover = 0u64;
                            let mut cwi = 0;
                            while cwi < mshrs[fs].num_waiters && cwi < MAX_W {
                                cover |= mshrs[fs].waiters[cwi].drain_mask;
                                cwi += 1;
                            }
                            self.chi_txn_req.call(WireTxnReq {
                                space: pure::key_space(mshrs[fs].line_addr),
                                op: if mshrs[fs].access_class == CLS_STORE {
                                    if cover == u64::MAX {
                                        ChiReqOp::MakeUnique
                                    } else {
                                        ChiReqOp::ReadUnique
                                    }
                                } else {
                                    ChiReqOp::ReadClean
                                },
                                line_addr: pure::key_pa(mshrs[fs].line_addr),
                                data: CACHE_LINE_ZERO,
                                exp_comp_ack: false,
                                qos: 0,
                                upgrade_id: 0,
                                owner_id: mid,
                                owner_valid: true,
                                size: CACHE_BLK_SIZE as u8,
                                order: CHI_ORDER_NONE,
                                mem_attr: 0,
                                excl: false,
                                tgt_node: 0,
                                tgt_valid: false,
                            });
                        } else {
                            self.pl2_mem_req.call(PL2MemReq {
                                space: pure::key_space(mshrs[fs].line_addr),
                                paddr: pure::key_pa(mshrs[fs].line_addr),
                                size: CACHE_BLK_SIZE as u8,
                                is_write: false,
                                access_class,
                                data: CACHE_LINE_ZERO,
                                id: mid,
                                memory_type: MEM_TYPE_CACHEABLE,
                                excl: false,
                                chi_order: CHI_ORDER_NONE,
                                chi_device: false,
                                endpoint: 0,
                            });
                        }
                        mshrs[fs].state = ST_MEM_ISSUED;
                        mshrs[fs].phase = TXN_PHASE_ACTIVE;
                        mshrs[fs].mem_id = mid;
                    }
                } else if let Some(ns) = nc_first {
                    let nc = ncs[ns];
                    // Exact transfer only: a bank-map beat issues as its
                    // gap-free span, or (scattered normal NC) as one exact
                    // byte for the current lane. Never a full line.
                    let mut req_paddr = nc.phys_addr;
                    let mut req_size = nc.size;
                    let mut req_data = if nc.is_load {
                        CACHE_LINE_ZERO
                    } else {
                        pure::scalar_to_line(nc.data, nc.size as usize)
                    };
                    if nc.use_bank_map {
                        if nc.seq_beat {
                            let mut lane = nc.beat_next as usize;
                            while lane < 16 && !nc.bank_map[lane].present {
                                lane += 1;
                            }
                            if lane < 16 {
                                let off = lane.wrapping_add(
                                    16usize.wrapping_mul(nc.bank_map[lane].bankaddr as usize),
                                );
                                req_paddr =
                                    pure::line_addr_of(nc.phys_addr).wrapping_add(off as u64);
                                req_size = 1;
                                if !nc.is_load {
                                    req_data = pure::scalar_to_line(nc.beat_data[lane] as u64, 1);
                                }
                                ncs[ns].beat_next = lane as u8;
                            }
                        } else {
                            let info = pure::nc_beat_info(&nc.bank_map);
                            let lo = ((info >> 8) & 0xFF) as usize;
                            let hi = ((info >> 16) & 0xFF) as usize;
                            req_paddr = pure::line_addr_of(nc.phys_addr).wrapping_add(lo as u64);
                            req_size = hi.wrapping_sub(lo).wrapping_add(1) as u8;
                            if !nc.is_load {
                                let mut dl = CACHE_LINE_ZERO;
                                let mut bn = 0usize;
                                while bn < 16 {
                                    if nc.bank_map[bn].present {
                                        let off = bn.wrapping_add(
                                            16usize.wrapping_mul(nc.bank_map[bn].bankaddr as usize),
                                        );
                                        if off >= lo && off.wrapping_sub(lo) < CACHE_BLK_SIZE {
                                            dl[off.wrapping_sub(lo)] = nc.beat_data[bn];
                                        }
                                    }
                                    bn += 1;
                                }
                                req_data = dl;
                            }
                        }
                    }
                    // Wire form: partition the exact span
                    // into the largest aligned power-of-two
                    // chunk within one line (6.1); device and
                    // exclusive spans already proved a single
                    // legal chunk above, scattered beats are
                    // one byte. Data rides span-relative.
                    let mut wire_addr = req_paddr;
                    let mut wire_size = req_size;
                    let mut wire_data = req_data;
                    if self.chi_demand_wire && !nc.seq_beat {
                        let done_off = nc.sub_off as usize;
                        wire_addr = req_paddr.wrapping_add(done_off as u64);
                        let remaining = (req_size as usize).wrapping_sub(done_off);
                        let mut chunk = 1usize;
                        while chunk.wrapping_mul(2) <= remaining {
                            chunk = chunk.wrapping_mul(2);
                        }
                        while chunk > 1
                            && (wire_addr as usize % chunk != 0
                                || (wire_addr & 63) as usize + chunk > CACHE_BLK_SIZE
                                // Endpoint width cap (6.1): a
                                // mapped normal-NC span partitions
                                // within its range at max_width.
                                || (nc.max_width != 0 && chunk > nc.max_width as usize))
                        {
                            chunk /= 2;
                        }
                        wire_size = chunk as u8;
                        wire_data = CACHE_LINE_ZERO;
                        let mut bi = 0usize;
                        while bi < chunk {
                            wire_data[bi] = req_data[done_off.wrapping_add(bi)];
                            bi += 1;
                        }
                    }
                    ncs[ns].cur_addr = if self.chi_demand_wire {
                        wire_addr
                    } else {
                        req_paddr
                    };
                    ncs[ns].cur_size = if self.chi_demand_wire {
                        wire_size
                    } else {
                        req_size
                    };
                    if self.chi_demand_wire {
                        self.chi_txn_req.call(WireTxnReq {
                            space: pure::key_space(wire_addr),
                            op: if nc.is_load {
                                ChiReqOp::ReadNoSnp
                            } else if wire_size as usize == CACHE_BLK_SIZE && wire_addr & 63 == 0 {
                                ChiReqOp::WriteNoSnpFull
                            } else {
                                ChiReqOp::WriteNoSnpPtl
                            },
                            line_addr: pure::key_pa(wire_addr),
                            data: wire_data,
                            exp_comp_ack: false,
                            qos: 0,
                            upgrade_id: 0,
                            owner_id: mid,
                            owner_valid: true,
                            size: wire_size,
                            order: nc.chi_order,
                            mem_attr: if nc.chi_device { MEM_ATTR_DEVICE } else { 0 },
                            // 6.3 exclusive form: only the NC
                            // slot LR/SC flag reaches the
                            // system monitor.
                            excl: nc.excl,
                            // Mapped endpoint home (6.1);
                            // clear routes to the default home.
                            tgt_node: nc.home_node,
                            tgt_valid: nc.home_valid,
                        });
                    } else {
                        self.pl2_mem_req.call(PL2MemReq {
                            space: pure::key_space(req_paddr),
                            paddr: pure::key_pa(req_paddr),
                            size: req_size,
                            is_write: !nc.is_load,
                            access_class: if nc.is_load {
                                MEM_ACCESS_DATA
                            } else {
                                MEM_ACCESS_STORE
                            },
                            data: req_data,
                            id: mid,
                            memory_type: nc.memory_type,
                            // §6.3 exclusive form: only the NC slot's
                            // LR/SC flag reaches the system monitor.
                            excl: nc.excl,
                            chi_order: nc.chi_order,
                            chi_device: nc.chi_device,
                            endpoint: nc.endpoint,
                        });
                    }
                    ncs[ns].issued = true;
                    ncs[ns].mem_id = mid;
                }
            }
        }

        // =================================================================
        // PHASE 4: REFILL-PUSH SEND (§3.6)
        // =================================================================
        let mut best_push: Option<usize> = None;
        let mut best_enq = 0u64;
        let mut pk = 0;
        while pk < PUSH_DEPTH {
            if push_q[pk].valid
                && push_q[pk].data_ready
                && !self.snoop_blocked(&snoops, push_q[pk].line_addr)
                && (best_push.is_none() || push_q[pk].enq_cycle < best_enq)
            {
                best_push = Some(pk);
                best_enq = push_q[pk].enq_cycle;
            }
            pk += 1;
        }
        if let Some(bp) = best_push {
            // Fresh-at-send reads the tag row and every
            // sector of the resident way (spec 2.2): claim
            // those RAMs through the ledger. A loss retains
            // the push entry exactly once and retries next
            // cycle; an aged push already holds the grant.
            if self.pl2_refill_push.rdy()
                && self.sched_fresh_claim(&mut sched, push_q[bp].line_addr, 0xF)
            {
                let pe = push_q[bp];
                // A5/H22 fresh-at-send: content is recomputed from
                // the freshest PL2-local version, never the version
                // latched at upsert. A drained store that landed
                // after enqueue is in the pushed line.
                let (fresh, _cover) = self.fresh_line(
                    pe.line_addr,
                    pe.line_data,
                    u64::MAX,
                    &mshrs,
                    &wbs,
                    arr_install,
                    arr_merge,
                    work_store,
                );
                self.pl2_refill_push.call(PL2RefillPush {
                    space: pure::key_space(pe.line_addr),
                    line_addr: pure::key_pa(pe.line_addr),
                    line_data: fresh,
                });
                push_q[bp] = PUSH_ENTRY_EMPTY;
                // Release MSHR push gates for this line.
                let mut mk = 0;
                while mk < NUM_MSHRS {
                    if mshrs[mk].valid
                        && mshrs[mk].line_addr == pe.line_addr
                        && mshrs[mk].push_needed
                        && mshrs[mk].push_enq_cycle <= cyc
                    {
                        mshrs[mk].push_done = true;
                    }
                    mk += 1;
                }
            }
        }

        // =================================================================
        // PHASE 5: RESPONSE EMISSION (§3.4 / §4.2) & MSHR RETIREMENT
        // =================================================================
        let mut load_budget = N_RD;
        let mut store_budget = 1usize;
        let ack_budget = 1usize;

        // 5a. Unified return arbitration (spec 4.2, F12).
        // Two-level selection: each cluster selects up to R
        // local load results (its oldest ready hit token or
        // MSHR waiter), the uncached engine presents its
        // oldest ready result, and the shared output admits
        // up to R across cluster 0, cluster 1 and NC by ready
        // age with rotating source priority (`ret_rr_load`).
        // Ready age is token `ready_cycle`, NC `ready_cycle`
        // (done cycle), MSHR waiter ready edge
        // max(accept+L2_LAT, fill_done+1) for loads and
        // fill_done+1 for ordered-store waiters. A load
        // waiter whose complete byte selection lies in a
        // critical beat already received (spec 3.4) uses
        // crit_cycle+1 in place of fill_done+1 and returns
        // before the remaining beat and the install; the
        // shared output admits it as a critical return
        // under the same cluster budget. Equal ages
        // use rotating source priority (`ret_rr_load` /
        // `ret_rr_store`); a grant advances the cursor past
        // the winner. Within a source, token queue order
        // (ready, seq), NC slot order and MSHR slot/waiter
        // order apply. A not-ready or gated token head does
        // not block NC/MSHR returns, and budgets stay
        // per-channel so a stalled channel never blocks
        // another; MSHR returns additionally spend their
        // own cluster's return budget (spec 2.2). Hit data arrives from the byte-select
        // stage register, patch-maintained; the only
        // emission-cycle overlay is a held store that has
        // not merged yet.
        self.hit_stage_advance(
            &mut toks,
            &mut push_q,
            &mut sched,
            cyc,
            true,
            &mut sector_rd_en,
        );
        let mut cluster_budget = [N_RD; NUM_CLUSTERS];
        while load_budget > 0 && self.l1d_pl2_load_resp.rdy() {
            // Winner over sources 0..NUM_CLUSTERS (cluster)
            // and NUM_CLUSTERS (NC); kind 0 = token (a =
            // slot, b = queue position), 1 = NC slot, 2 =
            // MSHR waiter (a = MSHR, b = waiter). The
            // global comparison (`pure::ret_better`) is the
            // per-cluster candidate selection without an
            // array sized from the cluster count, so larger
            // geometries return from every cluster, not
            // only the spec two.
            let mut win_source = usize::MAX;
            let mut win_ready = u64::MAX;
            let mut win_rot = usize::MAX;
            let mut win_kind = usize::MAX;
            let mut win_scan = usize::MAX;
            let mut win_a = 0usize;
            let mut win_b = 0usize;
            {
                let mut pos = 0usize;
                while pos < RESP_SLOTS {
                    match ret_load[pos] {
                        None => break,
                        Some(tk) => {
                            let t = toks[tk];
                            if t.valid
                                && t.stage == TOK_STAGE_DONE
                                && cyc >= t.ready_cycle
                                && (t.gate_wb.is_none() || t.gate_ok)
                            {
                                let cluster = pure::sched_cluster_geom(
                                    pure::extract_index(t.phys_addr, NUM_SETS),
                                    NUM_CLUSTERS,
                                );
                                if cluster_budget[cluster] > 0 {
                                    let rot = pure::ret_rotation(
                                        cluster,
                                        NUM_CLUSTERS + 1,
                                        ret_rr_load,
                                    );
                                    if pure::ret_better(
                                        t.ready_cycle, rot, 0, pos,
                                        win_ready, win_rot, win_kind, win_scan,
                                    ) {
                                        win_source = cluster;
                                        win_ready = t.ready_cycle;
                                        win_rot = rot;
                                        win_kind = 0;
                                        win_scan = pos;
                                        win_a = tk;
                                        win_b = pos;
                                    }
                                }
                            }
                        }
                    }
                    pos += 1;
                }
            }
            {
                let mut nk = 0;
                while nk < NUM_NC {
                    let nc = ncs[nk];
                    if nc.valid && nc.done && nc.is_load {
                        let rot = pure::ret_rotation(
                            NUM_CLUSTERS,
                            NUM_CLUSTERS + 1,
                            ret_rr_load,
                        );
                        if pure::ret_better(
                            nc.ready_cycle, rot, 1, nk,
                            win_ready, win_rot, win_kind, win_scan,
                        ) {
                            win_source = NUM_CLUSTERS;
                            win_ready = nc.ready_cycle;
                            win_rot = rot;
                            win_kind = 1;
                            win_scan = nk;
                            win_a = nk;
                            win_b = 0;
                        }
                    }
                    nk += 1;
                }
            }
            {
                let mut mk = 0;
                while mk < NUM_MSHRS {
                    // Settled fill, or a critical beat with a
                    // final verdict on a still-issued load
                    // entry (spec 3.4). A faulted entry never
                    // returns data early: the crit intake
                    // records only error-free returns, and
                    // the fault settlement is ST_PUSH_PENDING.
                    let crit_live = mshrs[mk].valid
                        && mshrs[mk].state == ST_MEM_ISSUED
                        && mshrs[mk].access_class == CLS_LOAD
                        && mshrs[mk].crit_mask != 0
                        && mshrs[mk].fault == 0;
                    if mshrs[mk].valid && (mshrs[mk].state >= ST_FILL_DONE || crit_live) {
                        let cluster = pure::sched_cluster_geom(mshrs[mk].index, NUM_CLUSTERS);
                        if cluster_budget[cluster] > 0 {
                            // Byte cover of the received beats.
                            let mut crit_cover = 0u64;
                            if mshrs[mk].crit_mask & 0b01 != 0 {
                                crit_cover |= 0xFFFF_FFFF;
                            }
                            if mshrs[mk].crit_mask & 0b10 != 0 {
                                crit_cover |= 0xFFFF_FFFF_0000_0000;
                            }
                            let mut wi = 0;
                            while wi < mshrs[mk].num_waiters && wi < MAX_W {
                                let wt = mshrs[mk].waiters[wi];
                                if wt.is_load && !wt.resp_issued {
                                    // Early only when the complete
                                    // byte selection (scalar span
                                    // and any bank-map beat) lies
                                    // in the received beats; a
                                    // selection crossing into the
                                    // owed beat waits for the fill.
                                    let mut covered = true;
                                    if crit_live && mshrs[mk].state < ST_FILL_DONE {
                                        let mut need = pure::span_mask(
                                            pure::byte_offset(wt.phys_addr),
                                            wt.size as usize,
                                        );
                                        if wt.use_bank_map {
                                            let mut bn = 0usize;
                                            while bn < 16 {
                                                if wt.bank_map[bn].present {
                                                    let bo = bn.wrapping_add(
                                                        16usize.wrapping_mul(
                                                            wt.bank_map[bn].bankaddr as usize,
                                                        ),
                                                    );
                                                    if bo < CACHE_BLK_SIZE {
                                                        need |= 1u64.wrapping_shl(bo as u32);
                                                    } else {
                                                        covered = false;
                                                    }
                                                }
                                                bn += 1;
                                            }
                                        }
                                        covered = covered && need & !crit_cover == 0;
                                    }
                                    if covered {
                                        let floor1 =
                                            wt.accept_cycle.wrapping_add(l2_lat_u64);
                                        let floor2 = if mshrs[mk].state >= ST_FILL_DONE {
                                            mshrs[mk].fill_done_cycle.wrapping_add(1)
                                        } else {
                                            mshrs[mk].crit_cycle.wrapping_add(1)
                                        };
                                        let ready = if floor1 > floor2 {
                                            floor1
                                        } else {
                                            floor2
                                        };
                                        if cyc >= ready {
                                            let rot = pure::ret_rotation(
                                                cluster,
                                                NUM_CLUSTERS + 1,
                                                ret_rr_load,
                                            );
                                            let scan = mk
                                                .wrapping_mul(MAX_W)
                                                .wrapping_add(wi);
                                            if pure::ret_better(
                                                ready, rot, 2, scan,
                                                win_ready, win_rot,
                                                win_kind, win_scan,
                                            ) {
                                                win_source = cluster;
                                                win_ready = ready;
                                                win_rot = rot;
                                                win_kind = 2;
                                                win_scan = scan;
                                                win_a = mk;
                                                win_b = wi;
                                            }
                                        }
                                    }
                                }
                                wi += 1;
                            }
                        }
                    }
                    mk += 1;
                }
            }
            if win_source == usize::MAX {
                break;
            }
            let win = win_source;
            let cand_win = (win_ready, win_kind, win_a, win_b);
            if win_kind == 0 {
                let tk = cand_win.2;
                let t = toks[tk];
                let mut resp_data = t.data;
                let mut resp_beat = t.beat_data;
                if t.fault == 0 {
                    if let Some(st) = work_store {
                        if st.memory_type == MEM_TYPE_CACHEABLE
                            && pure::line_addr_of(st.phys_addr)
                                == pure::line_addr_of(t.phys_addr)
                        {
                            let mut mask = 0u64;
                            let mut over = CACHE_LINE_ZERO;
                            if st.line_mask != 0 {
                                mask = st.line_mask;
                                over = st.line_data;
                            } else if st.cbo_type == CBO_ZERO {
                                mask = pure::span_mask(
                                    pure::byte_offset(st.phys_addr),
                                    st.size as usize,
                                );
                            } else if st.cbo_type == CBO_NONE
                                && st.size != 0
                                && st.size <= 8
                            {
                                mask = pure::span_mask(
                                    pure::byte_offset(st.phys_addr),
                                    st.size as usize,
                                );
                                over = pure::scalar_to_line_at(
                                    st.data,
                                    pure::byte_offset(st.phys_addr),
                                    st.size as usize,
                                );
                            }
                            if mask != 0 {
                                let line = pure::merge_masked(&t.stage_line, mask, &over);
                                resp_data = pure::extract_bytes(
                                    &line,
                                    pure::byte_offset(t.phys_addr),
                                    t.size as usize,
                                );
                                if t.use_bank_map {
                                    resp_beat =
                                        pure::extract_beat_bytes(&line, &t.bank_map);
                                }
                            }
                        }
                    }
                }
                self.l1d_pl2_load_resp.call(L1DPL2LoadResp { space: pure::key_space(t.phys_addr), tid: t.tid,
                    idx: t.idx,
                    is_frag1: t.is_frag1,
                    data: resp_data,
                    fault: t.fault,
                    cflow_hint: t.cflow_hint,
                    phys_addr: pure::key_pa(t.phys_addr),
                    size: t.size,
                    beat_data: resp_beat,
                    bank_map: t.bank_map,
                    use_bank_map: t.use_bank_map,
                    exok: t.exok,
                });
                toks[tk] = RESP_TOKEN_EMPTY;
                self.ret_remove(&mut ret_load, cand_win.3);
            } else if win_kind == 1 {
                let nk = cand_win.2;
                let nc = ncs[nk];
                let fault = if nc.resp_error { 1u16 } else { 0u16 };
                self.l1d_pl2_load_resp.call(L1DPL2LoadResp { space: pure::key_space(nc.phys_addr), tid: nc.tid,
                    idx: nc.idx,
                    is_frag1: nc.is_frag1,
                    data: nc.resp_data,
                    fault,
                    cflow_hint: nc.cflow_hint,
                    phys_addr: pure::key_pa(nc.phys_addr),
                    size: nc.size,
                    beat_data: nc.resp_beat_data,
                    bank_map: nc.bank_map,
                    use_bank_map: nc.use_bank_map,
                    exok: nc.resp_exok && fault == 0,
                });
                ncs[nk] = NC_SLOT_EMPTY;
            } else {
                let mk = cand_win.2;
                let wi = cand_win.3;
                let wt = mshrs[mk].waiters[wi];
                // Fresh-at-response reads the tag row and
                // the waiter's consumed sectors of the
                // resident way (spec 2.2): claim them
                // through the ledger. A loss retains the
                // waiter exactly once and retries next
                // cycle (return arbitration retains the
                // losing result, spec 4.2); a faulted
                // waiter consumes no array data.
                if mshrs[mk].fault == 0 {
                    let sectors = if wt.use_bank_map {
                        pure::sched_beat_sectors(&wt.bank_map)
                    } else {
                        pure::sched_span_sectors(
                            pure::byte_offset(wt.phys_addr),
                            wt.size as usize,
                        )
                    };
                    if !self.sched_fresh_claim(
                        &mut sched,
                        mshrs[mk].line_addr,
                        sectors,
                    ) {
                        break;
                    }
                }
                if mshrs[mk].state < ST_FILL_DONE {
                    crit_early_count = crit_early_count.wrapping_add(1);
                }
                // Fresh-at-response: a drain that landed after
                // the fill is in the waiter response, not the
                // latched fill version. An early critical
                // return bases on the received beats only;
                // the candidate check proved the waiter's
                // complete selection inside them, and the
                // overlay can only freshen those bytes.
                let mut crit_cover = 0u64;
                if mshrs[mk].crit_mask & 0b01 != 0 {
                    crit_cover |= 0xFFFF_FFFF;
                }
                if mshrs[mk].crit_mask & 0b10 != 0 {
                    crit_cover |= 0xFFFF_FFFF_0000_0000;
                }
                let (fresh, _cover) = self.fresh_line(
                    mshrs[mk].line_addr,
                    mshrs[mk].fill_data,
                    if mshrs[mk].state >= ST_FILL_DONE {
                        u64::MAX
                    } else {
                        crit_cover
                    },
                    &mshrs,
                    &wbs,
                    arr_install,
                    arr_merge,
                    work_store,
                );
                let val = if mshrs[mk].fault != 0 {
                    0
                } else {
                    pure::extract_bytes(
                        &fresh,
                        pure::byte_offset(wt.phys_addr),
                        wt.size as usize,
                    )
                };
                let beat_data = if mshrs[mk].fault != 0 || !wt.use_bank_map {
                    DCACHE_BEAT_ZERO
                } else {
                    pure::extract_beat_bytes(&fresh, &wt.bank_map)
                };
                self.l1d_pl2_load_resp.call(L1DPL2LoadResp { space: pure::key_space(wt.phys_addr), tid: wt.tid,
                    idx: wt.idx,
                    is_frag1: wt.is_frag1,
                    data: val,
                    fault: mshrs[mk].fault,
                    cflow_hint: wt.cflow_hint,
                    phys_addr: pure::key_pa(wt.phys_addr),
                    size: wt.size,
                    beat_data,
                    bank_map: wt.bank_map,
                    use_bank_map: wt.use_bank_map,
                    // Cacheable fill: no monitor operation.
                    exok: false,
                });
                mshrs[mk].waiters[wi].resp_issued = true;
            }
            if win < NUM_CLUSTERS {
                cluster_budget[win] = cluster_budget[win].wrapping_sub(1);
                // Probe counters name the first two clusters
                // (the spec geometry); returns from further
                // clusters spend their budget uncounted.
                if win == 0 {
                    sched_ret_cluster0_count =
                        sched_ret_cluster0_count.wrapping_add(1);
                } else if win == 1 {
                    sched_ret_cluster1_count =
                        sched_ret_cluster1_count.wrapping_add(1);
                }
            } else {
                sched_ret_nc_count = sched_ret_nc_count.wrapping_add(1);
            }
            ret_rr_load = (win + 1) % (NUM_CLUSTERS + 1);
            load_budget = load_budget.wrapping_sub(1);
        }
        while store_budget > 0 && self.l1d_pl2_store_resp.rdy() {
            let mut cand: [(u64, usize, usize, usize); 3] =
                [(u64::MAX, 0, 0, 0), (u64::MAX, 1, 0, 0), (u64::MAX, 2, 0, 0)];
            {
                let mut pos = 0;
                while pos < RESP_SLOTS {
                    match ret_store[pos] {
                        None => break,
                        Some(tk) => {
                            let t = toks[tk];
                            if t.valid
                                && cyc >= t.ready_cycle
                                && (t.gate_wb.is_none() || t.gate_ok)
                            {
                                cand[0] = (t.ready_cycle, 0, tk, pos);
                                break;
                            }
                        }
                    }
                    pos += 1;
                }
            }
            {
                let mut nk = 0;
                while nk < NUM_NC {
                    let nc = ncs[nk];
                    if nc.valid && nc.done && !nc.is_load && nc.ready_cycle < cand[1].0 {
                        cand[1] = (nc.ready_cycle, 1, nk, 0);
                    }
                    nk += 1;
                }
            }
            {
                let mut mk = 0;
                while mk < NUM_MSHRS {
                    if mshrs[mk].valid && mshrs[mk].state == ST_PUSH_PENDING {
                        let mut wi = 0;
                        while wi < mshrs[mk].num_waiters && wi < MAX_W {
                            let wt = mshrs[mk].waiters[wi];
                            if wt.resp_needed && !wt.resp_issued {
                                let ready = mshrs[mk].fill_done_cycle.wrapping_add(1);
                                if ready < cand[2].0 {
                                    cand[2] = (ready, 2, mk, wi);
                                }
                            }
                            wi += 1;
                        }
                    }
                    mk += 1;
                }
            }
            let mut winner: Option<usize> = None;
            {
                let mut ci = 0;
                while ci < 3 {
                    if cand[ci].0 != u64::MAX {
                        let better = match winner {
                            None => true,
                            Some(w) => {
                                cand[ci].0 < cand[w].0
                                    || (cand[ci].0 == cand[w].0
                                        && (ci + 3 - ret_rr_store) % 3
                                            < (w + 3 - ret_rr_store) % 3)
                            }
                        };
                        if better {
                            winner = Some(ci);
                        }
                    }
                    ci += 1;
                }
            }
            let win = match winner {
                Some(w) => w,
                None => break,
            };
            if win == 0 {
                let tk = cand[0].2;
                let pos = cand[0].3;
                let t = toks[tk];
                self.l1d_pl2_store_resp.call(L1DPL2StoreResp {tid: t.tid,
                    idx: t.idx,
                    is_frag1: t.is_frag1,
                    fault: t.fault,
                    // Token stores are cacheable/maintenance:
                    // no monitor operation, verdict clear.
                    exok: t.exok,
                });
                toks[tk] = RESP_TOKEN_EMPTY;
                self.ret_remove(&mut ret_store, pos);
            } else if win == 1 {
                let nk = cand[1].2;
                let nc = ncs[nk];
                let fault = if nc.resp_error { 1u16 } else { 0u16 };
                self.l1d_pl2_store_resp.call(L1DPL2StoreResp {tid: nc.tid,
                    idx: nc.idx,
                    is_frag1: nc.is_frag1,
                    fault,
                    exok: nc.resp_exok && fault == 0,
                });
                ncs[nk] = NC_SLOT_EMPTY;
            } else {
                let mk = cand[2].2;
                let wi = cand[2].3;
                let wt = mshrs[mk].waiters[wi];
                self.l1d_pl2_store_resp.call(L1DPL2StoreResp {tid: wt.tid,
                    idx: wt.idx,
                    is_frag1: wt.is_frag1,
                    fault: mshrs[mk].fault,
                    exok: false,
                });
                mshrs[mk].waiters[wi].resp_issued = true;
            }
            ret_rr_store = (win + 1) % 3;
            store_budget = store_budget.wrapping_sub(1);
        }
        if ack_budget > 0 && self.cache_ctrl_ack.rdy() {
            let mut pos = 0;
            while pos < RESP_SLOTS {
                match ret_ack[pos] {
                    None => break,
                    Some(tk) => {
                        let t = toks[tk];
                        if t.valid && cyc >= t.ready_cycle && (t.gate_wb.is_none() || t.gate_ok) {
                            self.cache_ctrl_ack
                                .call(CacheCtrlAck { tag: t.data as u16 });
                            toks[tk] = RESP_TOKEN_EMPTY;
                            self.ret_remove(&mut ret_ack, pos);
                            break;
                        }
                    }
                }
                pos += 1;
            }
        }

        // 5c. MSHR retirement: all waiters answered and the
        // push gate satisfied. A load waiter may respond
        // from fill data before a deferred install; the
        // entry retires only after installation/fault
        // settlement (ST_PUSH_PENDING), never losing the
        // install.
        {
            let mut mk3 = 0;
            while mk3 < NUM_MSHRS {
                if mshrs[mk3].valid && mshrs[mk3].phase == TXN_PHASE_RETIRE {
                    let mut all_done = mshrs[mk3].state >= ST_PUSH_PENDING;
                    let mut rwi = 0;
                    while rwi < mshrs[mk3].num_waiters && rwi < MAX_W {
                        if !mshrs[mk3].waiters[rwi].is_load {
                            if mshrs[mk3].state < ST_PUSH_PENDING {
                                all_done = false;
                                break;
                            }
                            if mshrs[mk3].waiters[rwi].resp_needed
                                && !mshrs[mk3].waiters[rwi].resp_issued
                            {
                                all_done = false;
                                break;
                            }
                        } else if !mshrs[mk3].waiters[rwi].resp_issued {
                            all_done = false;
                            break;
                        }
                        rwi += 1;
                    }
                    let push_ok = !mshrs[mk3].push_needed || mshrs[mk3].push_done;
                    if all_done && push_ok {
                        // Settlement released the reservation
                        // at install/fault; release again as a
                        // safety net so no owner outlives its
                        // transaction entry.
                        self.release_resv(&mut resvs, &mut mshrs, mk3);
                        // RETIRE->FREE: every waiter, push,
                        // reservation and protocol obligation
                        // is discharged; the slot is reusable.
                        mshrs[mk3] = pure::mshr_entry_empty::<MAX_W>();
                    }
                }
                mk3 += 1;
            }
        }

        // 5d. Service / A/D / feedback / order / async emission.
        // One transfer per channel per cycle; entries retain their
        // payload until the sink accepts (exactly once).
        let mut ic_sent = false;
        let mut mmu_sent = false;
        let mut icpf_sent = false;
        let mut si = 0;
        while si < 32 {
            let sv = svcs[si];
            if sv.valid && sv.done && !self.snoop_blocked(&snoops, pure::line_addr_of(sv.paddr)) {
                if sv.kind == SVC_IC
                    && !ic_sent
                    && self.ic_mem_resp.rdy()
                    && (sv.fault != 0
                        || self.sched_fresh_claim(
                            &mut sched,
                            pure::line_addr_of(sv.paddr),
                            0xF,
                        ))
                {
                    // Fresh-at-response for instruction fills too.
                    let (fresh, cover) = self.fresh_line(
                        pure::line_addr_of(sv.paddr),
                        sv.data,
                        u64::MAX,
                        &mshrs,
                        &wbs,
                        arr_install,
                        arr_merge,
                        work_store,
                    );
                    let _ = cover;
                    let (fresh, _) = {
                        let mut data = fresh;
                        let mut cover = 0u64;
                        if let Some(pr) = self
                            .l1d_undrained_probe
                            .try_call(pure::line_addr_of(sv.paddr))
                        {
                            data = pure::merge_masked(&data, pr.cover, &pr.data);
                            cover |= pr.cover;
                        }
                        if let Some(pr) = self
                            .bridge_undrained_probe
                            .try_call(pure::line_addr_of(sv.paddr))
                        {
                            data = pure::merge_masked(&data, pr.cover, &pr.data);
                            cover |= pr.cover;
                        }
                        (data, cover)
                    };
                    // I presence before ICache can accept (2.4).
                    {
                        let la_i = pure::line_addr_of(sv.paddr);
                        let index_i = pure::extract_index(la_i, NUM_SETS);
                        let tg_i = pure::extract_tag(la_i, idx_bits);
                        let mut wi = 0;
                        while wi < ASSOC {
                            if self.state_valid[pure::cluster_of(index_i, NUM_CLUSTERS)][pure::bank_of(index_i, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index_i, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index_i, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wi] && self.state_tag[pure::cluster_of(index_i, NUM_CLUSTERS)][pure::bank_of(index_i, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index_i, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index_i, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wi] == tg_i
                            {
                                if pres_i_set_count < 4 {
                                    pres_i_sets[pres_i_set_count] = SetWay {
                                        index: index_i,
                                        way: wi,
                                    };
                                    pres_i_set_count = pres_i_set_count.wrapping_add(1);
                                }
                                break;
                            }
                            wi += 1;
                        }
                    }
                    self.ic_mem_resp.call(ICacheMemResp {
                        valid: true,
                        data: if sv.fault != 0 {
                            Bits::<512>::ZERO
                        } else {
                            self.line_to_bits(&fresh)
                        },
                        mshr_id: sv.id,
                        error: sv.fault != 0,
                    });
                    ic_sent = true;
                    svcs[si] = SVC_ENTRY_EMPTY;
                } else if sv.kind == SVC_MMU_RD
                    && !mmu_sent
                    && self.mmu_pl2_resp.rdy()
                    && (sv.fault != 0
                        || self.sched_fresh_claim(
                            &mut sched,
                            pure::line_addr_of(sv.paddr),
                            pure::sched_span_sectors(
                                pure::byte_offset(sv.paddr),
                                8,
                            ),
                        ))
                {
                    let (fresh, _cover) = self.fresh_line(
                        pure::line_addr_of(sv.paddr),
                        sv.data,
                        u64::MAX,
                        &mshrs,
                        &wbs,
                        arr_install,
                        arr_merge,
                        work_store,
                    );
                    let (fresh, _) = {
                        let mut data = fresh;
                        let mut cover = 0u64;
                        if let Some(pr) = self
                            .l1d_undrained_probe
                            .try_call(pure::line_addr_of(sv.paddr))
                        {
                            data = pure::merge_masked(&data, pr.cover, &pr.data);
                            cover |= pr.cover;
                        }
                        if let Some(pr) = self
                            .bridge_undrained_probe
                            .try_call(pure::line_addr_of(sv.paddr))
                        {
                            data = pure::merge_masked(&data, pr.cover, &pr.data);
                            cover |= pr.cover;
                        }
                        (data, cover)
                    };
                    self.mmu_pl2_resp.call(MMUPL2Resp {
                        id: sv.id,
                        data: if sv.fault != 0 {
                            0
                        } else {
                            pure::extract_bytes(&fresh, pure::byte_offset(sv.paddr), 8)
                        },
                        fault: sv.fault,
                    });
                    mmu_sent = true;
                    svcs[si] = SVC_ENTRY_EMPTY;
                } else if (sv.kind == SVC_IPF || sv.kind == SVC_DPF)
                    && sv.dest == PF_DEST_ICACHE
                    && !icpf_sent
                    && self.ic_prefetch_push.rdy()
                    && (sv.fault != 0
                        || self.sched_fresh_claim(
                            &mut sched,
                            pure::line_addr_of(sv.paddr),
                            0xF,
                        ))
                {
                    let (fresh, _cover) = self.fresh_line(
                        pure::line_addr_of(sv.paddr),
                        sv.data,
                        u64::MAX,
                        &mshrs,
                        &wbs,
                        arr_install,
                        arr_merge,
                        work_store,
                    );
                    let (fresh, _) = {
                        let mut data = fresh;
                        let mut cover = 0u64;
                        if let Some(pr) = self
                            .l1d_undrained_probe
                            .try_call(pure::line_addr_of(sv.paddr))
                        {
                            data = pure::merge_masked(&data, pr.cover, &pr.data);
                            cover |= pr.cover;
                        }
                        if let Some(pr) = self
                            .bridge_undrained_probe
                            .try_call(pure::line_addr_of(sv.paddr))
                        {
                            data = pure::merge_masked(&data, pr.cover, &pr.data);
                            cover |= pr.cover;
                        }
                        (data, cover)
                    };
                    // I presence before ICache can accept (2.4).
                    {
                        let la_i = pure::line_addr_of(sv.paddr);
                        let index_i = pure::extract_index(la_i, NUM_SETS);
                        let tg_i = pure::extract_tag(la_i, idx_bits);
                        let mut wi = 0;
                        while wi < ASSOC {
                            if self.state_valid[pure::cluster_of(index_i, NUM_CLUSTERS)][pure::bank_of(index_i, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index_i, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index_i, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wi] && self.state_tag[pure::cluster_of(index_i, NUM_CLUSTERS)][pure::bank_of(index_i, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index_i, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index_i, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wi] == tg_i
                            {
                                if pres_i_set_count < 4 {
                                    pres_i_sets[pres_i_set_count] = SetWay {
                                        index: index_i,
                                        way: wi,
                                    };
                                    pres_i_set_count = pres_i_set_count.wrapping_add(1);
                                }
                                break;
                            }
                            wi += 1;
                        }
                    }
                    self.ic_prefetch_push.call(IcPrefetchPush {
                        space: pure::key_space(sv.paddr),
                        line_addr: pure::key_pa(pure::line_addr_of(sv.paddr)),
                        line_data: fresh,
                        epoch: sv.epoch,
                    });
                    self.pf_fb_enqueue(
                        &mut pf_fb,
                        sv.kind == SVC_IPF,
                        sv.source_id,
                        PF_EV_DELIVERED,
                    );
                    icpf_sent = true;
                    svcs[si] = SVC_ENTRY_EMPTY;
                }
            }
            si += 1;
        }
        let mut ai = 0;
        while ai < 2 {
            if ads[ai].valid && ads[ai].done && self.mmu_pl2_ad_resp.rdy() {
                self.mmu_pl2_ad_resp.call(MMUADResp {
                    id: ads[ai].id,
                    success: ads[ai].success,
                    fault: ads[ai].fault,
                });
                ads[ai] = AD_ENTRY_EMPTY;
                break;
            }
            ai += 1;
        }
        let mut ipf_fb_sent = false;
        let mut dpf_fb_sent = false;
        let mut fi = 0;
        while fi < 8 {
            let fb = pf_fb[fi];
            if fb.valid && fb.is_ipf && !ipf_fb_sent && self.ipf_feedback.rdy() {
                self.ipf_feedback.call(PrefetchFeedback {
                    source_id: fb.source_id,
                    event: fb.event,
                });
                pf_fb[fi] = PF_FB_EMPTY;
                ipf_fb_sent = true;
            } else if fb.valid && !fb.is_ipf && !dpf_fb_sent && self.dpf_feedback.rdy() {
                self.dpf_feedback.call(PrefetchFeedback {
                    source_id: fb.source_id,
                    event: fb.event,
                });
                pf_fb[fi] = PF_FB_EMPTY;
                dpf_fb_sent = true;
            }
            fi += 1;
        }
        // Order-cut completion (§6.3): every predecessor obligation
        // in the selected classes has drained. An empty predecessor
        // set completes immediately; unrelated classes proceed.
        let mut oi = 0;
        while oi < NUM_ORDER {
            if orders[oi].valid {
                let ord = orders[oi];
                let mut complete = true;
                if (ord.pred & (ORDER_CLASS_NC | ORDER_CLASS_IO)) != 0 {
                    let mut nk = 0;
                    while nk < NUM_NC {
                        let predecessor = ncs[nk].tid == ord.tid
                            && if ncs[nk].order != 0 && ord.cut != 0 {
                                ncs[nk].order <= ord.cut
                            } else {
                                ncs[nk].seq < ord.nc_cut_seq
                            };
                        if ncs[nk].valid
                            && predecessor
                            && (ord.pred & pure::order_class_of(ncs[nk].memory_type)) != 0
                        {
                            complete = false;
                            break;
                        }
                        nk += 1;
                    }
                }
                if complete && (ord.pred & ORDER_CLASS_CACHEABLE) != 0 {
                    if let Some(st) = work_store {
                        if st.memory_type == MEM_TYPE_CACHEABLE {
                            complete = false;
                        }
                    }
                    let mut mk = 0;
                    while complete && mk < NUM_MSHRS {
                        if mshrs[mk].valid
                            && mshrs[mk].access_class == CLS_STORE
                            && mshrs[mk].wseq < ord.write_cut
                        {
                            complete = false;
                        }
                        mk += 1;
                    }
                    let mut wk = 0;
                    while complete && wk < NUM_WB {
                        if wbs[wk].valid && wbs[wk].wseq < ord.write_cut {
                            complete = false;
                        }
                        wk += 1;
                    }
                    let mut aj = 0;
                    while complete && aj < 2 {
                        if ads[aj].valid && !ads[aj].done {
                            complete = false;
                        }
                        aj += 1;
                    }
                }
                if complete && self.order_done.rdy() {
                    self.order_done.call(OrderDone {
                        tid: ord.tid,
                        id: ord.id,
                    });
                    orders[oi] = ORDER_ENTRY_EMPTY;
                    break;
                }
            }
            oi += 1;
        }
        if async_wb.is_some() && self.async_fault.rdy() {
            if let Some(ev) = async_wb {
                self.async_fault.call(ev);
                async_wb = None;
            }
        } else if async_merge.is_some() && self.async_fault.rdy() {
            if let Some(ev) = async_merge {
                self.async_fault.call(ev);
                async_merge = None;
            }
        }
        // Endpoint records live only while a slot refers to them.
        let mut ei = 0;
        while ei < 8 {
            if nc_eps[ei].valid {
                let mut referenced = false;
                let mut nk = 0;
                while nk < NUM_NC {
                    if ncs[nk].valid && ncs[nk].endpoint == nc_eps[ei].key {
                        referenced = true;
                        break;
                    }
                    nk += 1;
                }
                if !referenced {
                    nc_eps[ei] = EP_ENTRY_EMPTY;
                }
            }
            ei += 1;
        }

        // =================================================================
        // PHASE 6: SNOOP / BACK-INVALIDATION ENGINE (spec 5.3/5.4)
        // =================================================================
        // Acknowledgment intake: exactly-once matching by identity.
        if let Some(ack) = self.pending_snoop_ack.try_consume() {
            let mut found = false;
            let mut i = 0;
            while i < PL2_SNOOP_SLOTS {
                if snoops[i].valid
                    && snoops[i].snoop_id == ack.snoop_id
                    && snoops[i].sent_d
                    && !snoops[i].ack_d
                {
                    snoops[i].ack_d = true;
                    snoops[i].departed_d = ack.departed;
                    found = true;
                    break;
                }
                i += 1;
            }
            assert!(found, "PL2CacheCL: unmatched L1D snoop acknowledgment");
        }
        if let Some(ack) = self.pending_ic_ack.try_consume() {
            let mut found = false;
            let mut i = 0;
            while i < PL2_SNOOP_SLOTS {
                if snoops[i].valid
                    && snoops[i].snoop_id == ack.snoop_id
                    && snoops[i].sent_i
                    && !snoops[i].ack_i
                {
                    snoops[i].ack_i = true;
                    found = true;
                    break;
                }
                i += 1;
            }
            assert!(found, "PL2CacheCL: unmatched ICache acknowledgment");
        }
        if let Some(ack) = self.pending_release_ack.try_consume() {
            let mut found = false;
            let mut i = 0;
            while i < PL2_SNOOP_SLOTS {
                if snoops[i].valid
                    && snoops[i].snoop_id == ack.snoop_id
                    && snoops[i].stage == SNOOP_STAGE_WAIT_RELEASE
                    && snoops[i].release_sent
                {
                    if snoops[i].kind == SNOOP_KIND_EXT {
                        snoops[i].stage = SNOOP_STAGE_WAIT_RESP;
                    } else {
                        snoops[i] = SNOOP_SLOT_EMPTY;
                    }
                    found = true;
                    break;
                }
                if snoops[i].valid
                    && snoops[i].snoop_id == ack.snoop_id
                    && snoops[i].stage == SNOOP_STAGE_WAIT_ACK
                    && snoops[i].sent_d
                    && !snoops[i].release_acked
                {
                    // The departure-notice acceptance overtook
                    // the snoop acknowledgment; latch it so the
                    // completion below does not wait again.
                    snoops[i].release_acked = true;
                    found = true;
                    break;
                }
                i += 1;
            }
            assert!(found, "PL2CacheCL: unmatched release acknowledgment");
        }

        let mut snoop_inv_budget = 1usize;
        let mut ic_inv_budget = 1usize;
        let mut release_budget = 1usize;
        let mut ext_resp_budget = 1usize;
        let mut sidx = 0;
        while sidx < PL2_SNOOP_SLOTS {
            if snoops[sidx].valid {
                let la = snoops[sidx].line_addr;
                // External order point: older same-line fills,
                // drains, writebacks and A/D writes serialize
                // first; new copies are already blocked.
                if snoops[sidx].kind == SNOOP_KIND_EXT
                    && snoops[sidx].stage == SNOOP_STAGE_WAIT_ORDER
                    && snoop_granted[sidx]
                {
                    let mut hazard = false;
                    let mut oi = 0;
                    while oi < PL2_SNOOP_SLOTS {
                        if oi != sidx
                            && snoops[oi].valid
                            && snoops[oi].line_addr == la
                            && snoops[oi].seq < snoops[sidx].seq
                        {
                            hazard = true;
                        }
                        oi += 1;
                    }
                    let mut mk = 0;
                    while mk < NUM_MSHRS {
                        // Installed MSHRs (push pending) do not
                        // block the order point: their push is
                        // revoked below and retirement follows.
                        if mshrs[mk].valid
                            && mshrs[mk].line_addr == la
                            && mshrs[mk].state < ST_PUSH_PENDING
                        {
                            hazard = true;
                        }
                        mk += 1;
                    }
                    let mut wk = 0;
                    while wk < NUM_WB {
                        if wbs[wk].valid
                            && wbs[wk].line_addr == la
                            && pure::is_copyback_op(wbs[wk].chi_op)
                        {
                            hazard = true;
                        }
                        wk += 1;
                    }
                    // An unpermissioned held write/CAS is not
                    // a hazard (spec 5.4): the snoop orders
                    // before it, its bytes are excluded from
                    // the snoop data below, and it rechecks
                    // the retained state (re-request or
                    // reacquire) after the snoop. Blocking
                    // here would deadlock against a grant
                    // that depends on this snoop response. A
                    // write/CAS that merged this cycle is
                    // already in the resident state and data
                    // selection; a store-miss MSHR or dirty
                    // writeback above still serializes first.
                    if !hazard {
                        let index = pure::extract_index(la, NUM_SETS);
                        let tg = pure::extract_tag(la, idx_bits);
                        let mut res_way: Option<usize> = None;
                        let mut w = 0;
                        while w < ASSOC {
                            if self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] && self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] == tg {
                                res_way = Some(w);
                                break;
                            }
                            w += 1;
                        }
                        // A fill installing this cycle is already
                        // ordered before the snoop.
                        if res_way.is_none() {
                            if let Some(inst) = arr_install {
                                if inst.index == index && inst.tag == tg {
                                    res_way = Some(inst.way);
                                }
                            }
                        }
                        // Resident state from valid/dirty/shared
                        // (spec 5.1), including a same-tick install
                        // or merge ordered before the snoop and a
                        // grant/update staged this tick. A merge
                        // implies UniqueDirty.
                        let (state, pres_i, pres_d) = match res_way {
                            Some(wy) => {
                                let inst_here = match arr_install {
                                    Some(inst) => {
                                        inst.index == index && inst.way == wy && inst.tag == tg
                                    }
                                    None => false,
                                };
                                let merge_here = match arr_merge {
                                    Some(mg) => mg.index == index && mg.way == wy,
                                    None => false,
                                };
                                let mut dirty = if inst_here {
                                    arr_install.expect("install").dirty
                                } else {
                                    self.state_dirty[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy]
                                };
                                let mut shared = if inst_here {
                                    arr_install.expect("install").shared
                                } else {
                                    self.state_shared[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy]
                                };
                                if merge_here {
                                    dirty = true;
                                    shared = false;
                                }
                                let mut soi = 0;
                                while soi < shared_op_count {
                                    let op = shared_ops[soi];
                                    if op.index == index && op.way == wy && op.tag == tg {
                                        shared = op.shared;
                                        if op.apply_dirty {
                                            dirty = op.dirty;
                                        }
                                    }
                                    soi += 1;
                                }
                                (
                                    match (shared, dirty) {
                                        (true, true) => CohState::SharedDirty,
                                        (true, false) => CohState::SharedClean,
                                        (false, true) => CohState::UniqueDirty,
                                        (false, false) => CohState::UniqueClean,
                                    },
                                    if inst_here {
                                        false
                                    } else {
                                        self.state_pres_i[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy]
                                    },
                                    if inst_here {
                                        false
                                    } else {
                                        self.state_pres_d[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy]
                                    },
                                )
                            }
                            None => (CohState::Invalid, false, false),
                        };
                        // SnpPreferUnique final action (5.3):
                        // grant=true permits the Unique action,
                        // but a live held write (retained store
                        // intake), PTE A/D CAS, or permission
                        // upgrade for the line clears it here;
                        // L1 presence is gated inside
                        // snoop_decision. Either protection
                        // takes the Shared action, so active
                        // local use (incl. an exclusive
                        // sequence on an L1-resident line) is
                        // not invalidated under it.
                        let mut prefer_unique_grant = snoops[sidx].prefer_unique_grant;
                        if snoops[sidx].op == SnoopOp::PreferUnique && prefer_unique_grant {
                            let mut held = false;
                            let mut ui = 0;
                            while ui < PL2_PERM_UPG_SLOTS {
                                if perm_upgs[ui].valid && perm_upgs[ui].line_addr == la {
                                    held = true;
                                }
                                ui += 1;
                            }
                            let mut ai = 0;
                            while ai < 2 {
                                if ads[ai].valid
                                    && !ads[ai].done
                                    && pure::line_addr_of(ads[ai].paddr) == la
                                {
                                    held = true;
                                }
                                ai += 1;
                            }
                            if let Some(st) = work_store {
                                if st.memory_type == MEM_TYPE_CACHEABLE
                                    && (st.cbo_type == CBO_NONE || st.cbo_type == CBO_ZERO)
                                    && pure::line_addr_of(st.phys_addr) == la
                                {
                                    held = true;
                                }
                            }
                            if held {
                                prefer_unique_grant = false;
                            }
                        }
                        if snoops[sidx].op == SnoopOp::PreferUnique {
                            if prefer_unique_grant && !pres_i && !pres_d {
                                prefer_unique_unique_count =
                                    prefer_unique_unique_count.wrapping_add(1);
                            } else {
                                prefer_unique_shared_count =
                                    prefer_unique_shared_count.wrapping_add(1);
                            }
                        }
                        let (fin, resp, dirty_transfer, backinv_i, backinv_d, event) =
                            crate::cl::pl2_chi::pure::snoop_decision(
                                snoops[sidx].op,
                                state,
                                pres_i,
                                pres_d,
                                snoops[sidx].ret_to_src,
                                false,
                                prefer_unique_grant,
                                snoops[sidx].do_not_go_to_sd,
                            );
                        snoops[sidx].backinv_i = backinv_i;
                        snoops[sidx].backinv_d = backinv_d;
                        snoops[sidx].ack_i = !backinv_i;
                        snoops[sidx].ack_d = !backinv_d;
                        snoops[sidx].resident_state = state;
                        snoops[sidx].final_state = fin;
                        snoops[sidx].final_invalid = fin == CohState::Invalid;
                        snoops[sidx].resp_data =
                            resp == SnoopRespKind::DataToSrc || resp == SnoopRespKind::DataForward;
                        snoops[sidx].dirty_transfer = dirty_transfer;
                        snoops[sidx].release_needed = event;
                        // Revoke older fill publications and stale
                        // service captures for the key (spec 2.4).
                        let mut pk = 0;
                        while pk < PUSH_DEPTH {
                            if push_q[pk].valid && push_q[pk].line_addr == la {
                                push_q[pk] = PUSH_ENTRY_EMPTY;
                            }
                            pk += 1;
                        }
                        let mut mk2 = 0;
                        while mk2 < NUM_MSHRS {
                            if mshrs[mk2].valid && mshrs[mk2].line_addr == la {
                                mshrs[mk2].push_needed = false;
                                mshrs[mk2].push_done = true;
                            }
                            mk2 += 1;
                        }
                        let mut sk = 0;
                        while sk < 32 {
                            if svcs[sk].valid
                                && svcs[sk].done
                                && pure::line_addr_of(svcs[sk].paddr) == la
                            {
                                svcs[sk].done = false;
                            }
                            sk += 1;
                        }
                        snoops[sidx].stage = SNOOP_STAGE_WAIT_ACK;
                    }
                }
                if snoops[sidx].valid && snoops[sidx].stage == SNOOP_STAGE_WAIT_ACK {
                    // Internal withdrawals purge staged publications
                    // once, before either request is sent.
                    if snoops[sidx].kind != SNOOP_KIND_EXT
                        && !snoops[sidx].sent_i
                        && !snoops[sidx].sent_d
                    {
                        let mut pk = 0;
                        while pk < PUSH_DEPTH {
                            if push_q[pk].valid && push_q[pk].line_addr == la {
                                push_q[pk] = PUSH_ENTRY_EMPTY;
                            }
                            pk += 1;
                        }
                        let mut mk2 = 0;
                        while mk2 < NUM_MSHRS {
                            if mshrs[mk2].valid && mshrs[mk2].line_addr == la {
                                mshrs[mk2].push_needed = false;
                                mshrs[mk2].push_done = true;
                            }
                            mk2 += 1;
                        }
                        let mut sk = 0;
                        while sk < 32 {
                            if svcs[sk].valid
                                && svcs[sk].done
                                && pure::line_addr_of(svcs[sk].paddr) == la
                            {
                                svcs[sk].done = false;
                            }
                            sk += 1;
                        }
                    }
                    if snoops[sidx].backinv_d
                        && !snoops[sidx].sent_d
                        && snoop_inv_budget > 0
                        && self.snoop_inv_req.rdy()
                    {
                        self.snoop_inv_req.call(SnoopInvReq {
                            space: pure::key_space(la),
                            line_addr: pure::key_pa(la),
                            snoop_id: snoops[sidx].snoop_id,
                            // Acknowledgment owed when an
                            // external invalidation event is
                            // needed, or for any internal
                            // withdrawal that departs. A
                            // downgrade departure stamps the
                            // plain identity on its notice.
                            event: snoops[sidx].kind != SNOOP_KIND_EXT
                                || snoops[sidx].release_needed,
                        });
                        snoops[sidx].sent_d = true;
                        snoop_inv_budget = snoop_inv_budget.wrapping_sub(1);
                    }
                    if snoops[sidx].backinv_i
                        && !snoops[sidx].sent_i
                        && ic_inv_budget > 0
                        && self.ic_inv_req.rdy()
                    {
                        self.ic_inv_req.call(IcInvReq {
                            space: pure::key_space(la),
                            line_addr: pure::key_pa(la),
                            snoop_id: snoops[sidx].snoop_id,
                        });
                        snoops[sidx].sent_i = true;
                        ic_inv_budget = ic_inv_budget.wrapping_sub(1);
                    }
                    // Snoop data capture needs the way/sector
                    // data grant (spec 2.2/5.3); a loss retries
                    // next cycle with acknowledgments latched.
                    let snoop_data_ok = if snoops[sidx].ack_i && snoops[sidx].ack_d {
                        // Capture reads the tag row as well
                        // as every data sector: peek both
                        // grants before claiming either, so a
                        // loss retries next cycle with
                        // acknowledgments latched.
                        let index_d = pure::extract_index(la, NUM_SETS);
                        let tg_d = pure::extract_tag(la, idx_bits);
                        let way_d = self.sched_resident_way(index_d, tg_d);
                        let tag_ok =
                            self.sched_tag_peek(&sched, index_d, la, false);
                        let data_ok = match way_d {
                            Some(wy) => self
                                .sched_data_peek(&sched, index_d, wy, 0xF, la, false),
                            None => true,
                        };
                        if tag_ok && data_ok {
                            let _ =
                                self.sched_tag_claim(&mut sched, index_d, la, false);
                            if let Some(wy) = way_d {
                                let _ = self.sched_data_claim(
                                    &mut sched, index_d, wy, 0xF, la, false,
                                );
                            }
                            true
                        } else {
                            sched.tag_conflicts =
                                sched.tag_conflicts.wrapping_add(1);
                            false
                        }
                    } else {
                        false
                    };
                    if snoops[sidx].ack_i && snoops[sidx].ack_d && snoop_data_ok {
                        // Presence clears only on acknowledgment.
                        let index = pure::extract_index(la, NUM_SETS);
                        let tg = pure::extract_tag(la, idx_bits);
                        let mut res_way: Option<usize> = None;
                        let mut w = 0;
                        while w < ASSOC {
                            if self.state_valid[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] && self.state_tag[pure::cluster_of(index, NUM_CLUSTERS)][pure::bank_of(index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] == tg {
                                res_way = Some(w);
                                break;
                            }
                            w += 1;
                        }
                        if res_way.is_none() {
                            if let Some(inst) = arr_install {
                                if inst.index == index && inst.tag == tg {
                                    res_way = Some(inst.way);
                                }
                            }
                        }
                        if let Some(wy) = res_way {
                            if snoops[sidx].backinv_d && pres_d_clear_count < 4 {
                                pres_d_clears[pres_d_clear_count] = SetWay { index, way: wy };
                                pres_d_clear_count = pres_d_clear_count.wrapping_add(1);
                            }
                            if snoops[sidx].backinv_i && pres_i_clear_count < 4 {
                                pres_i_clears[pres_i_clear_count] = SetWay { index, way: wy };
                                pres_i_clear_count = pres_i_clear_count.wrapping_add(1);
                            }
                        }
                        if snoops[sidx].kind == SNOOP_KIND_EXT {
                            // Deferred local write excluded
                            // (5.4): a held store that has not
                            // merged has no permission and its
                            // bytes must not enter snoop data;
                            // a merged store is in the resident
                            // copy / staged merge already.
                            let (fresh, cover) = self.fresh_line(
                                la,
                                CACHE_LINE_ZERO,
                                0,
                                &mshrs,
                                &wbs,
                                arr_install,
                                arr_merge,
                                None,
                            );
                            snoops[sidx].line_data = fresh;
                            snoops[sidx].data_valid = snoops[sidx].resp_data && cover == u64::MAX;
                            // The snoop final state supersedes
                            // a joined returned-state report
                            // for the line (spec 5.1/5.3): it
                            // retires here so a stale
                            // permission cannot resurrect on a
                            // later fill; a retained final
                            // state already stages as a delta
                            // below. Query and stash-decline
                            // change no state and keep the join.
                            if snoops[sidx].op != SnoopOp::Query
                                && snoops[sidx].op != SnoopOp::StashUnique
                                && snoops[sidx].op != SnoopOp::StashShared
                            {
                                let mut ji = 0;
                                while ji < PL2_PERM_JOIN_SLOTS {
                                    if let Some(joined) = perm_join[ji] {
                                        if pure::line_addr_of(joined.line_addr) == la {
                                            perm_join[ji] = None;
                                        }
                                    }
                                    ji += 1;
                                }
                            }
                            if snoops[sidx].final_invalid {
                                // A pending upgrade for a departed
                                // line must not suppress the next
                                // request for a later copy.
                                let mut ui = 0;
                                while ui < PL2_PERM_UPG_SLOTS {
                                    if perm_upgs[ui].valid && perm_upgs[ui].line_addr == la {
                                        perm_upgs[ui] = PERM_UPG_SLOT_EMPTY;
                                    }
                                    ui += 1;
                                }
                            }
                            if let Some(wy) = res_way {
                                if snoops[sidx].final_invalid {
                                    if valid_clear_count < 4 {
                                        valid_clears[valid_clear_count] = SetWay { index, way: wy };
                                        valid_clear_count = valid_clear_count.wrapping_add(1);
                                    }
                                    if dirty_clear_count < 4 {
                                        dirty_clears[dirty_clear_count] = SetWay { index, way: wy };
                                        dirty_clear_count = dirty_clear_count.wrapping_add(1);
                                    }
                                } else if snoops[sidx].dirty_transfer && dirty_clear_count < 4 {
                                    dirty_clears[dirty_clear_count] = SetWay { index, way: wy };
                                    dirty_clear_count = dirty_clear_count.wrapping_add(1);
                                }
                                // Retain the final permission state
                                // (spec 5.3): a downgrade to Shared
                                // and a discharged dirty obligation
                                // persist for the next snoop/write.
                                // Query/stash-decline change nothing
                                // and must not resurrect a state a
                                // grant already replaced.
                                if !snoops[sidx].final_invalid
                                    && snoops[sidx].op != SnoopOp::Query
                                    && snoops[sidx].op != SnoopOp::StashUnique
                                    && snoops[sidx].op != SnoopOp::StashShared
                                    && shared_op_count < PL2_SHARED_OPS
                                {
                                    shared_ops[shared_op_count] = SharedOp {
                                        index,
                                        way: wy,
                                        tag: tg,
                                        shared: snoops[sidx].final_state == CohState::SharedClean
                                            || snoops[sidx].final_state == CohState::SharedDirty,
                                        dirty: snoops[sidx].final_state == CohState::SharedDirty
                                            || snoops[sidx].final_state == CohState::UniqueDirty,
                                        apply_dirty: true,
                                        after_merge: true,
                                    };
                                    shared_op_count = shared_op_count.wrapping_add(1);
                                }
                            }
                        } else {
                            // Victim/maintenance withdrawal: a
                            // resident line's departure notice
                            // (L1DCache spec 3.7) is the LSQ
                            // release event; an absent copy
                            // creates no synthetic event for a
                            // local withdrawal (PL2 spec 3.10).
                            snoops[sidx].release_needed =
                                snoops[sidx].departed_d;
                        }
                        if snoops[sidx].departed_d
                            && snoops[sidx].release_needed
                        {
                            // Resident line with a release-event
                            // obligation: the departure notice
                            // carries the snoop identity and is
                            // the one LSQ event (PL2 spec 3.10).
                            // PL2 sends no second release event;
                            // it waits for the LSQ acceptance
                            // acknowledgment routed back through
                            // CacheCtrl, unless that acknowledgment
                            // already overtook the snoop ack. An
                            // absent line keeps the PL2-supplied
                            // event form; a downgrade departure
                            // (no obligation) stamped the plain
                            // identity and owes no acknowledgment.
                            snoops[sidx].release_via_notice = true;
                            if snoops[sidx].release_acked {
                                snoops[sidx].release_needed = false;
                            }
                        }
                        if snoops[sidx].release_needed {
                            snoops[sidx].stage = SNOOP_STAGE_WAIT_RELEASE;
                        } else if snoops[sidx].kind == SNOOP_KIND_EXT {
                            snoops[sidx].stage = SNOOP_STAGE_WAIT_RESP;
                        } else {
                            snoops[sidx] = SNOOP_SLOT_EMPTY;
                        }
                    }
                }
                if snoops[sidx].valid
                    && snoops[sidx].stage == SNOOP_STAGE_WAIT_RELEASE
                    && !snoops[sidx].release_sent
                    && snoops[sidx].release_via_notice
                {
                    // The departure notice already carries the
                    // event; only the acceptance acknowledgment
                    // is outstanding.
                    snoops[sidx].release_sent = true;
                }
                if snoops[sidx].valid
                    && snoops[sidx].stage == SNOOP_STAGE_WAIT_RELEASE
                    && !snoops[sidx].release_sent
                    && release_budget > 0
                    && self.release_event.rdy()
                {
                    self.release_event.call(ReleaseEvent {
                        space: pure::key_space(la),
                        line_addr: pure::key_pa(la),
                        snoop_id: snoops[sidx].snoop_id,
                    });
                    snoops[sidx].release_sent = true;
                    release_budget = release_budget.wrapping_sub(1);
                }
                if snoops[sidx].valid
                    && snoops[sidx].stage == SNOOP_STAGE_WAIT_RESP
                    && ext_resp_budget > 0
                    && self.ext_snoop_resp.rdy()
                {
                    self.ext_snoop_resp.call(ExtSnoopResp {
                        snoop_id: snoops[sidx].snoop_id,
                        data_valid: snoops[sidx].data_valid,
                        line_data: snoops[sidx].line_data,
                        departed_d: snoops[sidx].departed_d,
                        final_invalid: snoops[sidx].final_invalid,
                        dirty_transfer: snoops[sidx].dirty_transfer,
                        resident_state: snoops[sidx].resident_state,
                        final_state: snoops[sidx].final_state,
                    });
                    snoops[sidx] = SNOOP_SLOT_EMPTY;
                    ext_resp_budget = ext_resp_budget.wrapping_sub(1);
                }
            }
            sidx += 1;
        }

        // DVM dispatch (spec 5.3): the selected participant
        // starts only after both parts arrive; completion
        // waits for the participant. No tag lookup: resident
        // lines are untouched by a DVM operation.
        {
            let mut di = 0;
            while di < PL2_DVM_SLOTS {
                if dvms[di].valid && dvms[di].part0 && dvms[di].part1 {
                    if !dvms[di].sent {
                        match dvms[di].op {
                            DVM_OP_TLBI => {
                                if self.dvm_tlbi_req.rdy() {
                                    self.dvm_tlbi_req.call(dvms[di].tid);
                                    dvms[di].sent = true;
                                }
                            }
                            DVM_OP_IC_INV_PHYS | DVM_OP_IC_INV_VIRT => {
                                if self.dvm_ic_flush_req.rdy() {
                                    self.dvm_ic_flush_req.call(ICacheFlushReq {
                                        valid: true,
                                        fence_form: 0,
                                        fence_scope_addr: None,
                                        fence_scope_asid: None,
                                        fence_scope_vmid: None,
                                        flush_type: if dvms[di].op == DVM_OP_IC_INV_PHYS {
                                            FLUSH_INVALIDATE_ALL
                                        } else {
                                            FLUSH_INVALIDATE_BY_VA
                                        },
                                        vaddr: dvms[di].addr,
                                        vaddr_end: dvms[di].addr,
                                        tid: dvms[di].tid,
                                        cur_priv: 3,
                                        satp: 0,
                                        mxr: false,
                                        sum: false,
                                        v: false,
                                        force_virt: false,
                                        vsatp: 0,
                                        hgatp: 0,
                                        hade_m: false,
                                        hade_h: false,
                                        menvcfg_pbmt: false,
                                        henvcfg_pbmt: false,
                                    });
                                    dvms[di].sent = true;
                                }
                            }
                            DVM_OP_BP_INV => {
                                if self.dvm_bp_flush_req.rdy() {
                                    self.dvm_bp_flush_req.call(BTBFlushReq { valid: true });
                                    dvms[di].sent = true;
                                    // No ack port: acceptance is
                                    // the participant completion.
                                    dvms[di].acked = true;
                                }
                            }
                            _ => {
                                dvms[di].sent = true;
                                dvms[di].acked = true;
                            }
                        }
                    }
                    if dvms[di].acked && self.ext_dvm_resp.rdy() {
                        self.ext_dvm_resp.call(ExtDvmResp {
                            dvm_id: dvms[di].dvm_id,
                            op: dvms[di].op,
                        });
                        dvms[di] = DVM_SLOT_EMPTY;
                    }
                }
                di += 1;
            }
        }

        // =================================================================
        // PHASE 7: WARM-SHUTDOWN SEQUENCER (spec 6.4)
        // =================================================================
        // Drain predicate: no PL2-accepted local work live.
        // External snoop/DVM slots are service, not local
        // work: they continue until link deactivation and
        // only block the scan at their own line. Internal
        // victim/maintenance withdrawals are accepted work.
        let mut ws_quiescent = true;
        {
            let mut i = 0;
            while i < N_RD {
                if work_loads[i].is_some() {
                    ws_quiescent = false;
                }
                i += 1;
            }
            if work_store.is_some() || work_ctrl.is_some() {
                ws_quiescent = false;
            }
            let mut i = 0;
            while i < NUM_MSHRS {
                if mshrs[i].valid {
                    ws_quiescent = false;
                }
                i += 1;
            }
            let mut i = 0;
            while i < NUM_WB {
                if wbs[i].valid {
                    ws_quiescent = false;
                }
                i += 1;
            }
            let mut i = 0;
            while i < NUM_NC {
                if ncs[i].valid {
                    ws_quiescent = false;
                }
                i += 1;
            }
            let mut i = 0;
            while i < PUSH_DEPTH {
                if push_q[i].valid {
                    ws_quiescent = false;
                }
                i += 1;
            }
            let mut i = 0;
            while i < RESP_SLOTS {
                if toks[i].valid {
                    ws_quiescent = false;
                }
                i += 1;
            }
            let mut i = 0;
            while i < 32 {
                if svcs[i].valid {
                    ws_quiescent = false;
                }
                i += 1;
            }
            let mut i = 0;
            while i < 2 {
                if ads[i].valid {
                    ws_quiescent = false;
                }
                i += 1;
            }
            let mut i = 0;
            while i < 8 {
                if pf_fb[i].valid || nc_eps[i].valid {
                    ws_quiescent = false;
                }
                i += 1;
            }
            let mut i = 0;
            while i < NUM_ORDER {
                if orders[i].valid {
                    ws_quiescent = false;
                }
                i += 1;
            }
            let mut i = 0;
            while i < PL2_PERM_UPG_SLOTS {
                if perm_upgs[i].valid {
                    ws_quiescent = false;
                }
                i += 1;
            }
            let mut i = 0;
            while i < PL2_SNOOP_SLOTS {
                if snoops[i].valid && snoops[i].kind != SNOOP_KIND_EXT {
                    ws_quiescent = false;
                }
                i += 1;
            }
            let mut lane = 0;
            while lane < N_RD {
                let mut d = 0;
                while d < PL2_SPEC_CAP_DEPTH {
                    if spec_caps[lane][d].valid {
                        ws_quiescent = false;
                    }
                    d += 1;
                }
                lane += 1;
            }
            let mut i = 0;
            while i < PL2_KEEP_DEPTH {
                if keeps[i].valid {
                    ws_quiescent = false;
                }
                i += 1;
            }
            if async_wb.is_some() || async_merge.is_some() {
                ws_quiescent = false;
            }
        }
        if ws_phase == WS_DRAIN && ws_quiescent {
            ws_phase = WS_SCAN;
            ws_set = 0;
            ws_pass_found = false;
            ws_activity = false;
            ws_pass_count = ws_pass_count.wrapping_add(1);
        } else if ws_phase == WS_SCAN {
            if ws_store_seen || ws_perm_seen || arr_install.is_some() || arr_merge.is_some() {
                ws_activity = true;
            }
            if ws_set < NUM_SETS {
                // First resident way in this set whose removal
                // is not already staged this cycle (an
                // external snoop final-invalid staged above
                // removes its way at commit).
                let mut ws_way: Option<usize> = None;
                let mut w = 0;
                while w < ASSOC {
                    if self.state_valid[pure::cluster_of(ws_set, NUM_CLUSTERS)][pure::bank_of(ws_set, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][w] {
                        let mut staged_clear = false;
                        let mut vi = 0;
                        while vi < valid_clear_count {
                            if valid_clears[vi].index == ws_set && valid_clears[vi].way == w {
                                staged_clear = true;
                            }
                            vi += 1;
                        }
                        if !staged_clear && ws_way.is_none() {
                            ws_way = Some(w);
                        }
                    }
                    w += 1;
                }
                match ws_way {
                    None => {
                        // Scanning the tag row is a tag-RAM
                        // operation (spec 2.2): claim the
                        // subbank exclusively (the step names
                        // no line). A loss defers the scan
                        // step; the same set retries next
                        // cycle, so no set is skipped.
                        if self.sched_tag_claim_exclusive(&mut sched, ws_set) {
                            ws_set = ws_set.wrapping_add(1);
                        }
                    }
                    Some(wy) => {
                        ws_pass_found = true;
                        let la = pure::line_addr_from(self.state_tag[pure::cluster_of(ws_set, NUM_CLUSTERS)][pure::bank_of(ws_set, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy], ws_set, idx_bits);
                        // A staged array/permission/presence
                        // delta for this way, or live same-line
                        // snoop/writeback/MSHR work, serializes
                        // first: wait one cycle and re-read the
                        // committed state. This covers the
                        // retained-clean completion (success
                        // clears dirty, error restores it), the
                        // withdrawal acknowledgment presence
                        // clear, and an external snoop decision.
                        let mut ws_wait = false;
                        if let Some(inst) = arr_install {
                            if inst.index == ws_set && inst.way == wy {
                                ws_wait = true;
                            }
                        }
                        if let Some(mg) = arr_merge {
                            if mg.index == ws_set && mg.way == wy {
                                ws_wait = true;
                            }
                        }
                        let mut soi = 0;
                        while soi < shared_op_count {
                            if shared_ops[soi].index == ws_set && shared_ops[soi].way == wy {
                                ws_wait = true;
                            }
                            soi += 1;
                        }
                        let mut ci = 0;
                        while ci < dirty_clear_count {
                            if dirty_clears[ci].index == ws_set && dirty_clears[ci].way == wy {
                                ws_wait = true;
                            }
                            ci += 1;
                        }
                        let mut ci = 0;
                        while ci < pres_d_clear_count {
                            if pres_d_clears[ci].index == ws_set && pres_d_clears[ci].way == wy {
                                ws_wait = true;
                            }
                            ci += 1;
                        }
                        let mut ci = 0;
                        while ci < pres_i_clear_count {
                            if pres_i_clears[ci].index == ws_set && pres_i_clears[ci].way == wy {
                                ws_wait = true;
                            }
                            ci += 1;
                        }
                        let mut ci = 0;
                        while ci < pres_d_set_count {
                            if pres_d_sets[ci].index == ws_set && pres_d_sets[ci].way == wy {
                                ws_wait = true;
                            }
                            ci += 1;
                        }
                        let mut ci = 0;
                        while ci < pres_i_set_count {
                            if pres_i_sets[ci].index == ws_set && pres_i_sets[ci].way == wy {
                                ws_wait = true;
                            }
                            ci += 1;
                        }
                        let mut si = 0;
                        while si < PL2_SNOOP_SLOTS {
                            if snoops[si].valid && snoops[si].line_addr == la {
                                ws_wait = true;
                            }
                            si += 1;
                        }
                        let mut wi = 0;
                        while wi < NUM_WB {
                            if wbs[wi].valid && wbs[wi].line_addr == la {
                                ws_wait = true;
                            }
                            wi += 1;
                        }
                        let mut mi = 0;
                        while mi < NUM_MSHRS {
                            if mshrs[mi].valid && mshrs[mi].line_addr == la {
                                ws_wait = true;
                            }
                            mi += 1;
                        }
                        // Array grant for the scan action
                        // (spec 2.2): the tag row (metadata
                        // mutation / presence read) and, for
                        // a dirty capture, every data sector
                        // claim through the ledger like
                        // demand/maintenance. Peek both
                        // before claiming either; a loss
                        // defers this scan step exactly once
                        // (same set/way next cycle, nothing
                        // staged, no count taken). A step
                        // that cannot stage (no copyback
                        // slot / delta capacity) claims
                        // nothing, so the work that would
                        // free capacity is not blocked.
                        let mut ws_granted = true;
                        if !ws_wait {
                            let ws_dirty = self.state_dirty[pure::cluster_of(ws_set, NUM_CLUSTERS)][pure::bank_of(ws_set, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy];
                            let ws_pres = self.state_pres_i[pure::cluster_of(ws_set, NUM_CLUSTERS)][pure::bank_of(ws_set, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy]
                                || self.state_pres_d[pure::cluster_of(ws_set, NUM_CLUSTERS)][pure::bank_of(ws_set, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy];
                            let ws_can_stage = if ws_dirty {
                                dirty_clear_count < 4
                                    && {
                                        let mut free_wb = false;
                                        let mut wi = 0;
                                        while wi < NUM_WB {
                                            if !wbs[wi].valid {
                                                free_wb = true;
                                            }
                                            wi += 1;
                                        }
                                        free_wb
                                    }
                            } else if ws_pres {
                                true
                            } else {
                                valid_clear_count < 4 && dirty_clear_count < 4
                            };
                            if ws_can_stage {
                                let tag_ok = self
                                    .sched_tag_peek(&sched, ws_set, la, true);
                                let data_ok = if ws_dirty {
                                    self.sched_data_peek(
                                        &sched, ws_set, wy, 0xF, la, false,
                                    )
                                } else {
                                    true
                                };
                                if tag_ok && data_ok {
                                    let _ = self.sched_tag_claim(
                                        &mut sched, ws_set, la, true,
                                    );
                                    if ws_dirty {
                                        let _ = self.sched_data_claim(
                                            &mut sched, ws_set, wy, 0xF, la,
                                            false,
                                        );
                                    }
                                } else {
                                    ws_granted = false;
                                    sched.tag_conflicts =
                                        sched.tag_conflicts.wrapping_add(1);
                                }
                            }
                        }
                        if !ws_wait && ws_granted {
                            if self.state_dirty[pure::cluster_of(ws_set, NUM_CLUSTERS)][pure::bank_of(ws_set, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy] {
                                // Clean dirty retained first
                                // (WriteCleanFull): the copy and
                                // its L1 presence survive until
                                // the clean confirms; an error
                                // restores dirty above and this
                                // capture retries. Sbuffer bytes
                                // not yet drained merge later
                                // (withdrawal prerequisite) and
                                // re-dirty the line for a second
                                // clean before invalidation.
                                let mut wb_slot: Option<usize> = None;
                                let mut wi = 0;
                                while wi < NUM_WB {
                                    if !wbs[wi].valid && wb_slot.is_none() {
                                        wb_slot = Some(wi);
                                    }
                                    wi += 1;
                                }
                                if let Some(ws) = wb_slot {
                                    if dirty_clear_count < 4 {
                                        let mut se = 0usize;
                                        while se < PL2_NUM_SECTORS {
                                            sector_rd_en[se] =
                                                sector_rd_en[se].wrapping_add(1);
                                            se += 1;
                                        }
                                        wbs[ws] = WbEntry {
                                            valid: true,
                                            line_addr: la,
                                            line_data: pure::assemble_sectors(&self.state_data[pure::cluster_of(ws_set, NUM_CLUSTERS)][pure::bank_of(ws_set, NUM_CLUSTERS, NUM_BANKS)][pure::set_in_bank_of(ws_set, NUM_CLUSTERS, NUM_BANKS)][wy], PL2_SECTOR_MASK_ALL),
                                            mem_id: 0,
                                            issued: false,
                                            wseq: self.state_line_wseq[pure::cluster_of(ws_set, NUM_CLUSTERS)][pure::bank_of(ws_set, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy],
                                            retain: true,
                                            dirty_generation: self.state_dirty_gen[pure::cluster_of(ws_set, NUM_CLUSTERS)][pure::bank_of(ws_set, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy],
                                            loc_index: ws_set,
                                            loc_way: wy,
                                            permission: pure::coh_state_of(
                                                self.state_shared[pure::cluster_of(ws_set, NUM_CLUSTERS)][pure::bank_of(ws_set, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy],
                                                self.state_dirty[pure::cluster_of(ws_set, NUM_CLUSTERS)][pure::bank_of(ws_set, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy],
                                            ),
                                            release_phase: VICTIM_RELEASE_CAPTURED,
                                            copyback_id: next_copyback_seq,
                                            resv_generation: 0,
                                            resv_valid: false,
                                            chi_op: ChiReqOp::WriteCleanFull,
                                            cmo_after: 0,
                                        };
                                        next_copyback_seq =
                                            next_copyback_seq.wrapping_add(1);
                                        dirty_clears[dirty_clear_count] = SetWay {
                                            index: ws_set,
                                            way: wy,
                                        };
                                        dirty_clear_count = dirty_clear_count.wrapping_add(1);
                                        ws_clean_count = ws_clean_count.wrapping_add(1);
                                    }
                                }
                            } else if self.state_pres_i[pure::cluster_of(ws_set, NUM_CLUSTERS)][pure::bank_of(ws_set, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy] || self.state_pres_d[pure::cluster_of(ws_set, NUM_CLUSTERS)][pure::bank_of(ws_set, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy]
                            {
                                // Withdraw private L1 copies
                                // through the internal
                                // back-invalidation slot; presence
                                // clears only on acknowledgment.
                                if self.alloc_internal_snoop(
                                    &mut snoops,
                                    &mut next_snoop_id_alloc,
                                    &mut next_snoop_seq,
                                    SNOOP_KIND_MAINT,
                                    la,
                                    self.state_pres_i[pure::cluster_of(ws_set, NUM_CLUSTERS)][pure::bank_of(ws_set, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy],
                                    self.state_pres_d[pure::cluster_of(ws_set, NUM_CLUSTERS)][pure::bank_of(ws_set, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy],
                                ) {
                                    ws_withdraw_count = ws_withdraw_count.wrapping_add(1);
                                }
                            } else if valid_clear_count < 4 && dirty_clear_count < 4 {
                                // Clean, no private copies:
                                // silent removal (spec 5.1, as
                                // for a clean victim).
                                valid_clears[valid_clear_count] = SetWay {
                                    index: ws_set,
                                    way: wy,
                                };
                                valid_clear_count = valid_clear_count.wrapping_add(1);
                                dirty_clears[dirty_clear_count] = SetWay {
                                    index: ws_set,
                                    way: wy,
                                };
                                dirty_clear_count = dirty_clear_count.wrapping_add(1);
                                if self.state_pf_tag_valid[pure::cluster_of(ws_set, NUM_CLUSTERS)][pure::bank_of(ws_set, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy] && pf_tag_clear_count < 4 {
                                    self.pf_fb_enqueue(
                                        &mut pf_fb,
                                        self.state_pf_tag_ipf[pure::cluster_of(ws_set, NUM_CLUSTERS)][pure::bank_of(ws_set, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy],
                                        self.state_pf_tag_src[pure::cluster_of(ws_set, NUM_CLUSTERS)][pure::bank_of(ws_set, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(ws_set, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][wy],
                                        PF_EV_UNUSED,
                                    );
                                    pf_tag_clears[pf_tag_clear_count] = SetWay {
                                        index: ws_set,
                                        way: wy,
                                    };
                                    pf_tag_clear_count = pf_tag_clear_count.wrapping_add(1);
                                }
                                ws_invalidate_count = ws_invalidate_count.wrapping_add(1);
                            }
                        }
                    }
                }
            }
            if ws_set >= NUM_SETS {
                if !ws_pass_found && !ws_activity && ws_quiescent {
                    ws_phase = WS_DONE;
                    ws_done_pending = true;
                    ws_done_count = ws_done_count.wrapping_add(1);
                } else if ws_quiescent {
                    ws_set = 0;
                    ws_pass_found = false;
                    ws_activity = false;
                    ws_pass_count = ws_pass_count.wrapping_add(1);
                } else {
                    // Accepted work arrived during the pass
                    // (store drain, fill, clean writeback):
                    // drain it, then rescan from set zero.
                    ws_phase = WS_DRAIN;
                    ws_set = 0;
                }
            }
        }
        if ws_done_pending && self.warm_shutdown_done.rdy() {
            self.warm_shutdown_done.call(());
            ws_done_pending = false;
        }

        self.next_step.set(PL2StepDelta {
            arr_install,
            arr_merge,
            touch_count,
            touches,
            dirty_clear_count,
            dirty_clears,
            valid_clear_count,
            valid_clears,
            pres_d_set_count,
            pres_d_sets,
            pres_i_set_count,
            pres_i_sets,
            pres_d_clear_count,
            pres_d_clears,
            pres_i_clear_count,
            pres_i_clears,
            shared_op_count,
            shared_ops,
            next_perm_join: perm_join,
            perm_join_joined_count,
            perm_join_applied_count,
            next_dvm: dvms,
            next_dvm_hold: dvm_hold,
            next_perm_upg: perm_upgs,
            next_perm_upg_id_alloc: next_perm_upg_id,
            next_snoop: snoops,
            next_snoop_id_alloc,
            next_snoop_seq,
            pred_train_count,
            pred_trains,
            next_mshr: mshrs,
            next_resv: resvs,
            next_copyback_seq,
            resv_acquire_count,
            resv_stale_reject_count,
            resv_revoke_count,
            resv_wrap_drain_count,
            victim_dirty_again_count,
            txn_ready_count,
            txn_replay_count,
            txn_replay_select_count,
            next_wb: wbs,
            next_nc: ncs,
            next_push: push_q,
            next_tok: toks,
            next_mem_id_alloc: next_mem_id,
            next_rr_ptr,
            next_nc_rr_tid,
            set_wb_err,
            set_drain_err,
            prefer_unique_unique_count,
            prefer_unique_shared_count,
            next_held_loads: work_loads,
            next_held_store: work_store,
            next_held_ctrl: work_ctrl,
            next_svc: svcs,
            next_ad: ads,
            next_pf_fb: pf_fb,
            next_nc_ep: nc_eps,
            next_order: orders,
            next_nc_seq,
            next_write_seq,
            next_async_wb: async_wb,
            next_async_merge: async_merge,
            pf_tag_set_count,
            pf_tag_sets,
            pf_tag_clear_count,
            pf_tag_clears,
            next_spec_cap: spec_caps,
            next_keeps: keeps,
            next_ret_load: ret_load,
            next_ret_store: ret_store,
            next_ret_ack: ret_ack,
            next_tok_cursor: tok_cursor,
            next_tok_seq: tok_seq,
            next_ret_rr_load: ret_rr_load,
            next_ret_rr_store: ret_rr_store,
            next_sched_rr_lane: sched_rr_lane,
            next_sched_rr_spec: sched_rr_spec,
            next_sched_rr_svc: sched_rr_svc,
            next_sched_load_losses: sched_load_losses,
            next_sched_ctrl_losses: sched_ctrl_losses,
            next_sched_store_losses: sched_store_losses,
            sched_onerw_violation_count: sched.onerw_violations,
            sched_tag_conflict_count: sched.tag_conflicts,
            sched_data_conflict_count: sched.data_conflicts,
            sched_svc_deferral_count: sched.svc_deferrals,
            sched_ret_cluster0_count,
            sched_ret_cluster1_count,
            sched_ret_nc_count,
            crit_early_count,
            next_endpoint_map: endpoint_map,
            next_endpoint_cfg_refused: endpoint_cfg_refused,
            next_ws_phase: ws_phase,
            next_ws_set: ws_set,
            next_ws_pass_found: ws_pass_found,
            next_ws_activity: ws_activity,
            next_ws_done_pending: ws_done_pending,
            next_ws_req_count: ws_req_count,
            next_ws_done_count: ws_done_count,
            next_ws_resume_count: ws_resume_count,
            next_ws_refused_count: ws_refused_count,
            next_ws_clean_count: ws_clean_count,
            next_ws_withdraw_count: ws_withdraw_count,
            next_ws_invalidate_count: ws_invalidate_count,
            next_ws_pass_count: ws_pass_count,
            sector_rd_en,
        });
    }

    #[commit]
    pub fn commit(&mut self) {
        let a_lvls = self.assoc_levels;
        let mut sector_wr_en = [0u64; PL2_NUM_SECTORS];
        if let Some(d) = self.next_step.try_consume() {
            // 1. Array install first, then intake merges, PLRU touches, dirty/valid clears.
            if let Some(inst) = d.arr_install {
                self.state_valid[pure::cluster_of(inst.index, NUM_CLUSTERS)][pure::bank_of(inst.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(inst.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(inst.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][inst.way] = true;
                self.state_tag[pure::cluster_of(inst.index, NUM_CLUSTERS)][pure::bank_of(inst.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(inst.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(inst.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][inst.way] = inst.tag;
                // Full-line install: every sector RAM of
                // the way is write-enabled (spec 2.1).
                let inst_sectors = pure::split_sectors(&inst.data);
                let mut si = 0usize;
                while si < PL2_NUM_SECTORS {
                    self.state_data[pure::cluster_of(inst.index, NUM_CLUSTERS)][pure::bank_of(inst.index, NUM_CLUSTERS, NUM_BANKS)][pure::set_in_bank_of(inst.index, NUM_CLUSTERS, NUM_BANKS)][inst.way][si] = inst_sectors[si];
                    sector_wr_en[si] = sector_wr_en[si].wrapping_add(1);
                    si += 1;
                }
                self.state_dirty[pure::cluster_of(inst.index, NUM_CLUSTERS)][pure::bank_of(inst.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(inst.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(inst.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][inst.way] = inst.dirty;
                if inst.dirty {
                    // The installed dirty bytes are a new
                    // dirty generation for the way, distinct
                    // from any victim snapshot taken from it.
                    let gen = self.next_dirty_gen(
                        inst.index,
                        inst.way,
                        &d.next_wb,
                        &d.next_mshr,
                    );
                    self.state_dirty_gen[pure::cluster_of(inst.index, NUM_CLUSTERS)][pure::bank_of(inst.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(inst.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(inst.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][inst.way] = gen;
                }
                self.state_shared[pure::cluster_of(inst.index, NUM_CLUSTERS)][pure::bank_of(inst.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(inst.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(inst.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][inst.way] = inst.shared;
                self.state_line_wseq[pure::cluster_of(inst.index, NUM_CLUSTERS)][pure::bank_of(inst.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(inst.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(inst.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][inst.way] = if inst.dirty { inst.wseq } else { 0 };
                // Presence belongs to the resident key: a new key
                // starts with no L1 copies; the push set below
                // re-marks D presence in the same commit.
                self.state_pres_i[pure::cluster_of(inst.index, NUM_CLUSTERS)][pure::bank_of(inst.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(inst.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(inst.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][inst.way] = false;
                self.state_pres_d[pure::cluster_of(inst.index, NUM_CLUSTERS)][pure::bank_of(inst.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(inst.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(inst.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][inst.way] = false;
                self.state_repl_bits[pure::cluster_of(inst.index, NUM_CLUSTERS)][pure::bank_of(inst.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(inst.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(inst.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)] =
                    pure::plru_touch_bits(self.state_repl_bits[pure::cluster_of(inst.index, NUM_CLUSTERS)][pure::bank_of(inst.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(inst.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(inst.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)], inst.way, a_lvls);
            }
            // Grant/update permission deltas, then the merge
            // they may release, then snoop final-state deltas
            // (see SharedOp ordering).
            let mut pass = 0;
            while pass < 2 {
                let mut soi = 0;
                while soi < d.shared_op_count {
                    let op = d.shared_ops[soi];
                    if op.after_merge == (pass == 1)
                        && self.state_valid[pure::cluster_of(op.index, NUM_CLUSTERS)][pure::bank_of(op.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(op.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(op.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][op.way]
                        && self.state_tag[pure::cluster_of(op.index, NUM_CLUSTERS)][pure::bank_of(op.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(op.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(op.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][op.way] == op.tag
                    {
                        self.state_shared[pure::cluster_of(op.index, NUM_CLUSTERS)][pure::bank_of(op.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(op.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(op.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][op.way] = op.shared;
                        if op.apply_dirty {
                            self.state_dirty[pure::cluster_of(op.index, NUM_CLUSTERS)][pure::bank_of(op.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(op.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(op.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][op.way] = op.dirty;
                            if !op.dirty {
                                self.state_line_wseq[pure::cluster_of(op.index, NUM_CLUSTERS)][pure::bank_of(op.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(op.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(op.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][op.way] = 0;
                            }
                        }
                    }
                    soi += 1;
                }
                if pass == 0 {
                    if let Some(mg) = d.arr_merge {
                        // Masked merge: only sectors holding a
                        // masked byte are write-enabled; the
                        // other sector RAMs are untouched.
                        let mg_sector_mask = pure::sector_mask_of_byte_mask(mg.mask);
                        let mut si = 0usize;
                        while si < PL2_NUM_SECTORS {
                            if (mg_sector_mask.wrapping_shr(si as u32) & 1) != 0 {
                                self.state_data[pure::cluster_of(mg.index, NUM_CLUSTERS)][pure::bank_of(mg.index, NUM_CLUSTERS, NUM_BANKS)][pure::set_in_bank_of(mg.index, NUM_CLUSTERS, NUM_BANKS)][mg.way][si] = pure::merge_sector(
                                    &self.state_data[pure::cluster_of(mg.index, NUM_CLUSTERS)][pure::bank_of(mg.index, NUM_CLUSTERS, NUM_BANKS)][pure::set_in_bank_of(mg.index, NUM_CLUSTERS, NUM_BANKS)][mg.way][si],
                                    si,
                                    mg.mask,
                                    &mg.data,
                                );
                                sector_wr_en[si] = sector_wr_en[si].wrapping_add(1);
                            }
                            si += 1;
                        }
                        self.state_dirty[pure::cluster_of(mg.index, NUM_CLUSTERS)][pure::bank_of(mg.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(mg.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(mg.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][mg.way] = true;
                        // Every dirtying merge is a new dirty
                        // generation: a clean/victim snapshot
                        // taken before it owns only the older
                        // bytes (spec 3.3).
                        let gen = self.next_dirty_gen(
                            mg.index,
                            mg.way,
                            &d.next_wb,
                            &d.next_mshr,
                        );
                        self.state_dirty_gen[pure::cluster_of(mg.index, NUM_CLUSTERS)][pure::bank_of(mg.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(mg.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(mg.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][mg.way] = gen;
                        self.state_shared[pure::cluster_of(mg.index, NUM_CLUSTERS)][pure::bank_of(mg.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(mg.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(mg.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][mg.way] = false;
                        self.state_line_wseq[pure::cluster_of(mg.index, NUM_CLUSTERS)][pure::bank_of(mg.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(mg.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(mg.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][mg.way] = mg.wseq;
                    }
                }
                pass += 1;
            }
            let mut ti = 0;
            while ti < d.touch_count {
                let sw = d.touches[ti];
                self.state_repl_bits[pure::cluster_of(sw.index, NUM_CLUSTERS)][pure::bank_of(sw.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)] =
                    pure::plru_touch_bits(self.state_repl_bits[pure::cluster_of(sw.index, NUM_CLUSTERS)][pure::bank_of(sw.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)], sw.way, a_lvls);
                ti += 1;
            }
            let mut di = 0;
            while di < d.dirty_clear_count {
                let sw = d.dirty_clears[di];
                self.state_dirty[pure::cluster_of(sw.index, NUM_CLUSTERS)][pure::bank_of(sw.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][sw.way] = false;
                self.state_line_wseq[pure::cluster_of(sw.index, NUM_CLUSTERS)][pure::bank_of(sw.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][sw.way] = 0;
                di += 1;
            }
            let mut vi = 0;
            while vi < d.valid_clear_count {
                let sw = d.valid_clears[vi];
                self.state_valid[pure::cluster_of(sw.index, NUM_CLUSTERS)][pure::bank_of(sw.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][sw.way] = false;
                self.state_shared[pure::cluster_of(sw.index, NUM_CLUSTERS)][pure::bank_of(sw.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][sw.way] = false;
                self.state_line_wseq[pure::cluster_of(sw.index, NUM_CLUSTERS)][pure::bank_of(sw.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][sw.way] = 0;
                self.state_pf_tag_valid[pure::cluster_of(sw.index, NUM_CLUSTERS)][pure::bank_of(sw.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][sw.way] = false;
                self.state_pres_i[pure::cluster_of(sw.index, NUM_CLUSTERS)][pure::bank_of(sw.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][sw.way] = false;
                self.state_pres_d[pure::cluster_of(sw.index, NUM_CLUSTERS)][pure::bank_of(sw.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][sw.way] = false;
                vi += 1;
            }
            let mut pci = 0;
            while pci < d.pf_tag_clear_count {
                let sw = d.pf_tag_clears[pci];
                self.state_pf_tag_valid[pure::cluster_of(sw.index, NUM_CLUSTERS)][pure::bank_of(sw.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][sw.way] = false;
                pci += 1;
            }
            let mut psi = 0;
            while psi < d.pf_tag_set_count {
                let op = d.pf_tag_sets[psi];
                if self.state_valid[pure::cluster_of(op.index, NUM_CLUSTERS)][pure::bank_of(op.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(op.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(op.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][op.way] {
                    self.state_pf_tag_valid[pure::cluster_of(op.index, NUM_CLUSTERS)][pure::bank_of(op.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(op.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(op.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][op.way] = true;
                    self.state_pf_tag_src[pure::cluster_of(op.index, NUM_CLUSTERS)][pure::bank_of(op.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(op.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(op.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][op.way] = op.src;
                    self.state_pf_tag_ipf[pure::cluster_of(op.index, NUM_CLUSTERS)][pure::bank_of(op.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(op.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(op.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][op.way] = op.is_ipf;
                }
                psi += 1;
            }
            let mut pdi = 0;
            while pdi < d.pres_d_clear_count {
                let sw = d.pres_d_clears[pdi];
                self.state_pres_d[pure::cluster_of(sw.index, NUM_CLUSTERS)][pure::bank_of(sw.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][sw.way] = false;
                pdi += 1;
            }
            let mut pii = 0;
            while pii < d.pres_i_clear_count {
                let sw = d.pres_i_clears[pii];
                self.state_pres_i[pure::cluster_of(sw.index, NUM_CLUSTERS)][pure::bank_of(sw.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][sw.way] = false;
                pii += 1;
            }
            let mut pi = 0;
            while pi < d.pres_d_set_count {
                let sw = d.pres_d_sets[pi];
                self.state_pres_d[pure::cluster_of(sw.index, NUM_CLUSTERS)][pure::bank_of(sw.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][sw.way] = true;
                pi += 1;
            }
            let mut pji = 0;
            while pji < d.pres_i_set_count {
                let sw = d.pres_i_sets[pji];
                self.state_pres_i[pure::cluster_of(sw.index, NUM_CLUSTERS)][pure::bank_of(sw.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][sw.way] = true;
                pji += 1;
            }
            let mut qi = 0;
            while qi < d.pred_train_count {
                let sw = d.pred_trains[qi];
                // Predictor row folds the line number by XOR
                // (3.2); `sw.index` carries that row.
                self.state_pred[pure::cluster_of(sw.index, NUM_CLUSTERS)][pure::bank_of(sw.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)] =
                    pure::pred_train_packed(self.state_pred[pure::cluster_of(sw.index, NUM_CLUSTERS)][pure::bank_of(sw.index, NUM_CLUSTERS, NUM_BANKS)][pure::subbank_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)][pure::tag_row_of(sw.index, NUM_CLUSTERS, NUM_BANKS, NUM_SUBBANKS)], sw.way);
                qi += 1;
            }

            // 2. Control tables & cursors.
            self.state_mshr = d.next_mshr;
            self.state_resv = d.next_resv;
            self.state_copyback_seq = d.next_copyback_seq;
            if d.resv_acquire_count > 0 {
                probe!(self.state_resv_acquire_count += d.resv_acquire_count as u64);
            }
            if d.resv_stale_reject_count > 0 {
                probe!(self.state_resv_stale_reject_count += d.resv_stale_reject_count as u64);
            }
            if d.resv_revoke_count > 0 {
                probe!(self.state_resv_revoke_count += d.resv_revoke_count as u64);
            }
            if d.resv_wrap_drain_count > 0 {
                probe!(self.state_resv_wrap_drain_count += d.resv_wrap_drain_count as u64);
            }
            if d.victim_dirty_again_count > 0 {
                probe!(self.state_victim_dirty_again_count += d.victim_dirty_again_count as u64);
            }
            if d.txn_ready_count > 0 {
                probe!(self.state_txn_ready_count += d.txn_ready_count as u64);
            }
            if d.txn_replay_count > 0 {
                probe!(self.state_txn_replay_count += d.txn_replay_count as u64);
            }
            if d.txn_replay_select_count > 0 {
                probe!(
                    self.state_txn_replay_select_count += d.txn_replay_select_count as u64
                );
            }
            self.state_wb_buf = d.next_wb;
            self.state_nc_slot = d.next_nc;
            self.state_push_q = d.next_push;
            self.state_resp_tok = d.next_tok;
            self.state_mem_id_alloc = d.next_mem_id_alloc;
            self.state_rr_ptr = d.next_rr_ptr;
            self.state_nc_rr_tid = d.next_nc_rr_tid;
            if d.set_wb_err {
                probe!(self.state_wb_err_sticky = true);
            }
            if d.set_drain_err {
                probe!(self.state_drain_err_sticky = true);
            }
            if d.prefer_unique_unique_count > 0 {
                probe!(
                    self.state_prefer_unique_unique_action += d.prefer_unique_unique_count as u64
                );
            }
            if d.prefer_unique_shared_count > 0 {
                probe!(
                    self.state_prefer_unique_shared_action += d.prefer_unique_shared_count as u64
                );
            }
            self.state_dvm = d.next_dvm;
            self.state_dvm_hold = d.next_dvm_hold;
            self.state_perm_upg = d.next_perm_upg;
            self.state_perm_join = d.next_perm_join;
            if d.perm_join_joined_count > 0 {
                probe!(
                    self.state_perm_join_joined += d.perm_join_joined_count as u64
                );
            }
            if d.perm_join_applied_count > 0 {
                probe!(
                    self.state_perm_join_applied += d.perm_join_applied_count as u64
                );
            }
            self.state_perm_upg_id_alloc = d.next_perm_upg_id_alloc;
            self.state_snoop = d.next_snoop;
            self.state_snoop_id_alloc = d.next_snoop_id_alloc;
            self.state_snoop_seq = d.next_snoop_seq;
            self.state_held_loads = d.next_held_loads;
            self.state_held_store = d.next_held_store;
            self.state_held_ctrl = d.next_held_ctrl;
            self.state_svc = d.next_svc;
            self.state_ad = d.next_ad;
            self.state_pf_fb = d.next_pf_fb;
            self.state_nc_ep = d.next_nc_ep;
            self.state_order = d.next_order;
            self.state_nc_seq = d.next_nc_seq;
            self.state_write_seq = d.next_write_seq;
            self.state_async_wb = d.next_async_wb;
            self.state_async_merge = d.next_async_merge;
            self.state_spec_cap = d.next_spec_cap;
            self.state_keeps = d.next_keeps;
            self.state_ret_load = d.next_ret_load;
            self.state_ret_store = d.next_ret_store;
            self.state_ret_ack = d.next_ret_ack;
            self.state_tok_cursor = d.next_tok_cursor;
            self.state_tok_seq = d.next_tok_seq;
            self.state_ret_rr_load = d.next_ret_rr_load;
            self.state_ret_rr_store = d.next_ret_rr_store;
            self.state_sched_rr_lane = d.next_sched_rr_lane;
            self.state_sched_rr_spec = d.next_sched_rr_spec;
            self.state_sched_rr_svc = d.next_sched_rr_svc;
            self.state_sched_load_losses = d.next_sched_load_losses;
            self.state_sched_ctrl_losses = d.next_sched_ctrl_losses;
            self.state_sched_store_losses = d.next_sched_store_losses;
            if d.sched_onerw_violation_count > 0 {
                probe!(
                    self.state_sched_1rw_violations
                        += d.sched_onerw_violation_count as u64
                );
            }
            if d.sched_tag_conflict_count > 0 {
                probe!(
                    self.state_sched_tag_conflicts += d.sched_tag_conflict_count as u64
                );
            }
            if d.sched_data_conflict_count > 0 {
                probe!(
                    self.state_sched_data_conflicts += d.sched_data_conflict_count as u64
                );
            }
            if d.sched_svc_deferral_count > 0 {
                probe!(
                    self.state_sched_svc_deferrals += d.sched_svc_deferral_count as u64
                );
            }
            if d.sched_ret_cluster0_count > 0 {
                probe!(
                    self.state_sched_ret_cluster0 += d.sched_ret_cluster0_count as u64
                );
            }
            if d.sched_ret_cluster1_count > 0 {
                probe!(
                    self.state_sched_ret_cluster1 += d.sched_ret_cluster1_count as u64
                );
            }
            if d.sched_ret_nc_count > 0 {
                probe!(self.state_sched_ret_nc += d.sched_ret_nc_count as u64);
            }
            if d.crit_early_count > 0 {
                probe!(self.state_crit_early_count += d.crit_early_count as u64);
            }
            self.state_endpoint_map = d.next_endpoint_map;
            self.state_endpoint_cfg_refused = d.next_endpoint_cfg_refused;
            self.state_ws_phase = d.next_ws_phase;
            self.state_ws_set = d.next_ws_set;
            self.state_ws_pass_found = d.next_ws_pass_found;
            self.state_ws_activity = d.next_ws_activity;
            self.state_ws_done_pending = d.next_ws_done_pending;
            self.state_ws_req_count = d.next_ws_req_count;
            self.state_ws_done_count = d.next_ws_done_count;
            self.state_ws_resume_count = d.next_ws_resume_count;
            self.state_ws_refused_count = d.next_ws_refused_count;
            self.state_ws_clean_count = d.next_ws_clean_count;
            self.state_ws_withdraw_count = d.next_ws_withdraw_count;
            self.state_ws_invalidate_count = d.next_ws_invalidate_count;
            self.state_ws_pass_count = d.next_ws_pass_count;
            probe!(
                self.state_sector_rd_en =
                    pure::sector_en_merged(self.state_sector_rd_en, d.sector_rd_en)
            );
        }
        probe!(
            self.state_sector_wr_en =
                pure::sector_en_merged(self.state_sector_wr_en, sector_wr_en)
        );
        self.state_cycle = self.state_cycle.wrapping_add(1);
    }
}

/// Boundary sink for PL2 service outputs whose consumers are owned
/// by other blocks (prefetchers/LSQ order; ICache/MMU/async-fault
/// in block tests only). Every `#[caller]` must bind before
/// elaboration. The composed CPU routes ICache/MMU service
/// responses and async faults to their real consumers and binds
/// only the residual outputs here (see
/// `bind_pl2_service_sink_residual`); block tests bind the full
/// set via `bind_pl2_service_sink` and count events.
#[cl_component]
pub struct PL2ServiceSinkCL {
    #[probe(state, layer = "debug", default = 0)]
    pub state_events: ProbeState<u64>,
    #[pending]
    q: PendingBatch<u8, 64>,
    // Demand-wire requests sunk in standalone legacy mode:
    // counted, must stay zero there (demand rides the
    // legacy port); demand-wire benches rebind the caller.
    #[state(default = 0)]
    pub state_chi_txn_count: u64,
    /// Warm-shutdown done emissions sunk standalone (the
    /// composed CPU rebinds the caller to `SnoopPortCL`).
    #[state(default = 0)]
    pub state_ws_done_count: u64,
    #[pending]
    q_chi_txn: PendingBatch<WireTxnReq, 4>,
    #[pending]
    q_ws_done: PendingBatch<(), 4>,
    // Standalone snoop auto-acknowledgment: one held ack per
    // channel, emitted the cycle after the request. Departed is
    // reported false: a standalone PL2 has no L1 copy to depart.
    #[pending]
    pending_d_ack: Pending<SnoopInvAck>,
    #[pending]
    pending_i_ack: Pending<IcInvAck>,
    #[pending]
    pending_rel_ack: Pending<ReleaseAck>,
    #[state(default = None)]
    state_d_ack_hold: Option<SnoopInvAck>,
    #[state(default = None)]
    state_i_ack_hold: Option<IcInvAck>,
    #[state(default = None)]
    state_rel_ack_hold: Option<ReleaseAck>,
    #[pending]
    next_d_ack_pop: Pending<bool>,
    #[pending]
    next_i_ack_pop: Pending<bool>,
    #[pending]
    next_rel_ack_pop: Pending<bool>,
    // Standalone permission/DVM auto-completion: a Unique
    // grant (echoing the request identity) and participant
    // completions the cycle after the request, so a
    // standalone PL2 never wedges a held write or DVM. This
    // sink is a boundary placeholder, not grant semantics:
    // compositions with a real adapter/participants rebind
    // these outputs (last bind wins).
    #[pending]
    pending_perm_grant: Pending<PermUpgradeGrant>,
    #[pending]
    pending_dvm_tlbi_done: Pending<usize>,
    #[pending]
    pending_dvm_ic_ack: Pending<ICacheFlushAck>,
    #[state(default = None)]
    state_perm_grant_hold: Option<PermUpgradeGrant>,
    #[state(default = None)]
    state_dvm_tlbi_hold: Option<usize>,
    #[state(default = None)]
    state_dvm_ic_hold: Option<ICacheFlushAck>,
    #[pending]
    next_perm_grant_pop: Pending<bool>,
    #[pending]
    next_dvm_tlbi_pop: Pending<bool>,
    #[pending]
    next_dvm_ic_pop: Pending<bool>,
    #[caller]
    pub snoop_inv_ack_out: Caller<SnoopInvAck, ()>,
    #[caller]
    pub ic_inv_ack_out: Caller<IcInvAck, ()>,
    #[caller]
    pub release_ack_out: Caller<ReleaseAck, ()>,
    #[caller]
    pub perm_upgrade_grant_out: Caller<PermUpgradeGrant, ()>,
    #[caller]
    pub dvm_tlbi_complete_out: Caller<usize, ()>,
    #[caller]
    pub dvm_ic_flush_ack_out: Caller<ICacheFlushAck, ()>,
}

impl PL2ServiceSinkCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl PL2ServiceSinkCL {
    #[callee]
    pub fn ic_mem_resp_in(&mut self, _m: ICacheMemResp) {
        self.q.push(1);
    }
    #[callee]
    pub fn mmu_pl2_resp_in(&mut self, _m: MMUPL2Resp) {
        self.q.push(2);
    }
    #[callee]
    pub fn mmu_pl2_ad_resp_in(&mut self, _m: MMUADResp) {
        self.q.push(3);
    }
    #[callee]
    pub fn ic_prefetch_push_in(&mut self, _m: IcPrefetchPush) {
        self.q.push(4);
    }
    #[callee]
    pub fn ipf_feedback_in(&mut self, _m: PrefetchFeedback) {
        self.q.push(5);
    }
    #[callee]
    pub fn dpf_feedback_in(&mut self, _m: PrefetchFeedback) {
        self.q.push(6);
    }
    #[callee]
    pub fn order_done_in(&mut self, _m: OrderDone) {
        self.q.push(7);
    }
    /// Standalone PL2 has no L1D/bridge store queue: the
    /// undrained probe answers empty (no undrained bytes).
    #[callee]
    pub fn undrained_probe_in(&self, _la: u64) -> UndrainedProbeResp {
        crate::cl::types::UNDRAINED_PROBE_EMPTY
    }
    #[callee]
    pub fn async_fault_in(&mut self, _m: AsyncFault) {
        self.q.push(8);
    }
    #[callee]
    pub fn chi_txn_req_in(&mut self, m: WireTxnReq) {
        self.q_chi_txn.push(m);
    }
    #[callee]
    pub fn warm_shutdown_done_in(&mut self, _m: ()) {
        self.q.push(19);
        self.q_ws_done.push(());
    }
    #[callee(rdy = !self.pending_d_ack.valid() && self.state_d_ack_hold.is_none())]
    pub fn snoop_inv_req_in(&mut self, m: SnoopInvReq) {
        self.q.push(9);
        self.pending_d_ack.set(SnoopInvAck {
            snoop_id: m.snoop_id,
            departed: false,
        });
    }
    #[callee(rdy = !self.pending_i_ack.valid() && self.state_i_ack_hold.is_none())]
    pub fn ic_inv_req_in(&mut self, m: IcInvReq) {
        self.q.push(10);
        self.pending_i_ack.set(IcInvAck {
            snoop_id: m.snoop_id,
        });
    }
    #[callee(rdy = !self.pending_rel_ack.valid() && self.state_rel_ack_hold.is_none())]
    pub fn release_event_in(&mut self, m: ReleaseEvent) {
        self.q.push(11);
        self.pending_rel_ack.set(ReleaseAck {
            snoop_id: m.snoop_id,
        });
    }
    #[callee]
    pub fn ext_snoop_resp_in(&mut self, _m: ExtSnoopResp) {
        self.q.push(12);
    }
    #[callee(rdy = !self.pending_perm_grant.valid() && self.state_perm_grant_hold.is_none())]
    pub fn perm_upgrade_req_in(&mut self, m: PermUpgradeReq) {
        self.q.push(14);
        self.pending_perm_grant.set(PermUpgradeGrant {
            space: m.space,
            line_addr: m.line_addr,
            granted_state: if m.resident_state == CohState::SharedDirty
                || m.resident_state == CohState::UniqueDirty
            {
                CohState::UniqueDirty
            } else {
                CohState::UniqueClean
            },
            upgrade_id: m.upgrade_id,
        });
    }
    #[callee(rdy = !self.pending_dvm_tlbi_done.valid() && self.state_dvm_tlbi_hold.is_none())]
    pub fn dvm_tlbi_req_in(&mut self, tid: usize) {
        self.q.push(15);
        self.pending_dvm_tlbi_done.set(tid);
    }
    #[callee(rdy = !self.pending_dvm_ic_ack.valid() && self.state_dvm_ic_hold.is_none())]
    pub fn dvm_ic_flush_req_in(&mut self, _m: ICacheFlushReq) {
        self.q.push(16);
        self.pending_dvm_ic_ack
            .set(ICacheFlushAck { flush_ack: true });
    }
    #[callee]
    pub fn dvm_bp_flush_req_in(&mut self, _m: BTBFlushReq) {
        self.q.push(17);
    }
    #[callee]
    pub fn ext_dvm_resp_in(&mut self, _m: ExtDvmResp) {
        self.q.push(18);
    }
    /// Self-sink forms for the residual binding.
    #[callee]
    pub fn perm_upgrade_grant_sink_in(&mut self, _m: PermUpgradeGrant) {}
    #[callee]
    pub fn dvm_tlbi_complete_sink_in(&mut self, _m: usize) {}
    #[callee]
    pub fn dvm_ic_flush_ack_sink_in(&mut self, _m: ICacheFlushAck) {}
    /// Self-sink for the ack callers when the composition routes
    /// the real acknowledgments (residual binding).
    #[callee]
    pub fn snoop_inv_ack_sink_in(&mut self, _m: SnoopInvAck) {}
    #[callee]
    pub fn ic_inv_ack_sink_in(&mut self, _m: IcInvAck) {}
    #[callee]
    pub fn release_ack_sink_in(&mut self, _m: ReleaseAck) {}
    #[once]
    pub fn up_once_acks(&mut self) {
        if let Some(ack) = self.state_d_ack_hold {
            if self.snoop_inv_ack_out.rdy() {
                self.snoop_inv_ack_out.call(ack);
                self.next_d_ack_pop.set(true);
            }
        }
        if let Some(ack) = self.state_i_ack_hold {
            if self.ic_inv_ack_out.rdy() {
                self.ic_inv_ack_out.call(ack);
                self.next_i_ack_pop.set(true);
            }
        }
        if let Some(ack) = self.state_rel_ack_hold {
            if self.release_ack_out.rdy() {
                self.release_ack_out.call(ack);
                self.next_rel_ack_pop.set(true);
            }
        }
        if let Some(g) = self.state_perm_grant_hold {
            if self.perm_upgrade_grant_out.rdy() {
                self.perm_upgrade_grant_out.call(g);
                self.next_perm_grant_pop.set(true);
            }
        }
        if let Some(tid) = self.state_dvm_tlbi_hold {
            if self.dvm_tlbi_complete_out.rdy() {
                self.dvm_tlbi_complete_out.call(tid);
                self.next_dvm_tlbi_pop.set(true);
            }
        }
        if let Some(ack) = self.state_dvm_ic_hold {
            if self.dvm_ic_flush_ack_out.rdy() {
                self.dvm_ic_flush_ack_out.call(ack);
                self.next_dvm_ic_pop.set(true);
            }
        }
    }
    #[callee]
    pub fn return_hint_in(&mut self, _m: Pl2ReturnHint) {
        self.q.push(13);
    }
    #[commit]
    pub fn commit(&mut self) {
        for _ in self.q.drain() {
            probe!(self.state_events += 1);
        }
        for _ in self.q_chi_txn.drain() {
            self.state_chi_txn_count = self.state_chi_txn_count.wrapping_add(1);
        }
        for _ in self.q_ws_done.drain() {
            self.state_ws_done_count = self.state_ws_done_count.wrapping_add(1);
        }
        if let Some(pop) = self.next_d_ack_pop.try_consume() {
            if pop {
                self.state_d_ack_hold = None;
            }
        }
        if let Some(pop) = self.next_i_ack_pop.try_consume() {
            if pop {
                self.state_i_ack_hold = None;
            }
        }
        if let Some(pop) = self.next_rel_ack_pop.try_consume() {
            if pop {
                self.state_rel_ack_hold = None;
            }
        }
        if self.state_d_ack_hold.is_none() {
            if let Some(ack) = self.pending_d_ack.try_consume() {
                self.state_d_ack_hold = Some(ack);
            }
        }
        if self.state_i_ack_hold.is_none() {
            if let Some(ack) = self.pending_i_ack.try_consume() {
                self.state_i_ack_hold = Some(ack);
            }
        }
        if self.state_rel_ack_hold.is_none() {
            if let Some(ack) = self.pending_rel_ack.try_consume() {
                self.state_rel_ack_hold = Some(ack);
            }
        }
        if let Some(pop) = self.next_perm_grant_pop.try_consume() {
            if pop {
                self.state_perm_grant_hold = None;
            }
        }
        if let Some(pop) = self.next_dvm_tlbi_pop.try_consume() {
            if pop {
                self.state_dvm_tlbi_hold = None;
            }
        }
        if let Some(pop) = self.next_dvm_ic_pop.try_consume() {
            if pop {
                self.state_dvm_ic_hold = None;
            }
        }
        if self.state_perm_grant_hold.is_none() {
            if let Some(g) = self.pending_perm_grant.try_consume() {
                self.state_perm_grant_hold = Some(g);
            }
        }
        if self.state_dvm_tlbi_hold.is_none() {
            if let Some(tid) = self.pending_dvm_tlbi_done.try_consume() {
                self.state_dvm_tlbi_hold = Some(tid);
            }
        }
        if self.state_dvm_ic_hold.is_none() {
            if let Some(ack) = self.pending_dvm_ic_ack.try_consume() {
                self.state_dvm_ic_hold = Some(ack);
            }
        }
    }
}

/// Boundary sink for the service sink ack callers when the
/// composition routes the real acknowledgments (residual
/// binding): a separate component, since a caller bound to its
/// own component is a combinational self-loop.
#[cl_component]
pub struct PL2AckSinkCL {}

impl PL2AckSinkCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl PL2AckSinkCL {
    #[callee]
    pub fn snoop_inv_ack_in(&mut self, _m: SnoopInvAck) {}
    #[callee]
    pub fn ic_inv_ack_in(&mut self, _m: IcInvAck) {}
    #[callee]
    pub fn release_ack_in(&mut self, _m: ReleaseAck) {}
    #[callee]
    pub fn perm_upgrade_grant_in(&mut self, _m: PermUpgradeGrant) {}
    #[callee]
    pub fn dvm_tlbi_complete_in(&mut self, _m: usize) {}
    #[callee]
    pub fn dvm_ic_flush_ack_in(&mut self, _m: ICacheFlushAck) {}
}

/// Bind the permission-upgrade and DVM outputs to the service
/// sink (auto-grant / auto-participant) and route its grant
/// and DVM completions back into PL2. A composition with a
/// real CHI adapter or participants rebinds the individual
/// outputs after this helper (last bind wins); see
/// `bind_pl2_dvm_tlbi`. For the CleanUnique adapter the
/// rebind is exactly: `dut.perm_upgrade_req` to the
/// adapter's request callee, the sink's
/// `perm_upgrade_grant_out` to `PL2AckSinkCL` (so the PL2
/// grant callee keeps one calling action), and the
/// adapter's grant caller to `dut.perm_upgrade_grant`.
pub fn bind_pl2_perm_dvm_sink<
    const NUM_SETS: usize,
    const ASSOC: usize,
    const NUM_MSHRS: usize,
    const MAX_W: usize,
    const NUM_WB: usize,
    const NUM_NC: usize,
    const PUSH_DEPTH: usize,
    const N_RD: usize,
    const L2_LAT: usize,
    const RESP_SLOTS: usize,
    const NUM_CLUSTERS: usize,
    const NUM_BANKS: usize,
    const SETS_PER_BANK: usize,
    const NUM_SUBBANKS: usize,
    const TAG_ROWS: usize,
    const NUM_ORDER: usize,
>(
    dut: &ratchet::CompHandle<
        PL2CacheCL<
            NUM_SETS,
            ASSOC,
            NUM_MSHRS,
            MAX_W,
            NUM_WB,
            NUM_NC,
            PUSH_DEPTH,
            N_RD,
            L2_LAT,
            RESP_SLOTS,
            NUM_CLUSTERS,
            NUM_BANKS,
            SETS_PER_BANK,
            NUM_SUBBANKS,
            TAG_ROWS,
            NUM_ORDER,
        >,
    >,
    sink: &ratchet::CompHandle<PL2ServiceSinkCL>,
) {
    let mut d = dut.borrow_mut();
    ratchet::bind(
        &mut d.perm_upgrade_req,
        sink,
        PL2ServiceSinkCL::perm_upgrade_req_in_ref(),
    );
    ratchet::bind(
        &mut d.dvm_tlbi_req,
        sink,
        PL2ServiceSinkCL::dvm_tlbi_req_in_ref(),
    );
    ratchet::bind(
        &mut d.dvm_ic_flush_req,
        sink,
        PL2ServiceSinkCL::dvm_ic_flush_req_in_ref(),
    );
    ratchet::bind(
        &mut d.dvm_bp_flush_req,
        sink,
        PL2ServiceSinkCL::dvm_bp_flush_req_in_ref(),
    );
    ratchet::bind(
        &mut d.ext_dvm_resp,
        sink,
        PL2ServiceSinkCL::ext_dvm_resp_in_ref(),
    );
    drop(d);
    let mut sk = sink.borrow_mut();
    ratchet::bind(
        &mut sk.perm_upgrade_grant_out,
        dut,
        PL2CacheCL::<
            NUM_SETS,
            ASSOC,
            NUM_MSHRS,
            MAX_W,
            NUM_WB,
            NUM_NC,
            PUSH_DEPTH,
            N_RD,
            L2_LAT,
            RESP_SLOTS,
            NUM_CLUSTERS,
            NUM_BANKS,
            SETS_PER_BANK,
            NUM_SUBBANKS,
            TAG_ROWS,
            NUM_ORDER,
        >::perm_upgrade_grant_ref(),
    );
    ratchet::bind(
        &mut sk.dvm_tlbi_complete_out,
        dut,
        PL2CacheCL::<
            NUM_SETS,
            ASSOC,
            NUM_MSHRS,
            MAX_W,
            NUM_WB,
            NUM_NC,
            PUSH_DEPTH,
            N_RD,
            L2_LAT,
            RESP_SLOTS,
            NUM_CLUSTERS,
            NUM_BANKS,
            SETS_PER_BANK,
            NUM_SUBBANKS,
            TAG_ROWS,
            NUM_ORDER,
        >::dvm_tlbi_complete_ref(),
    );
    ratchet::bind(
        &mut sk.dvm_ic_flush_ack_out,
        dut,
        PL2CacheCL::<
            NUM_SETS,
            ASSOC,
            NUM_MSHRS,
            MAX_W,
            NUM_WB,
            NUM_NC,
            PUSH_DEPTH,
            N_RD,
            L2_LAT,
            RESP_SLOTS,
            NUM_CLUSTERS,
            NUM_BANKS,
            SETS_PER_BANK,
            NUM_SUBBANKS,
            TAG_ROWS,
            NUM_ORDER,
        >::dvm_ic_flush_ack_ref(),
    );
}

/// Route DVM TLB invalidation to the real TLBI barrier
/// controller (MMU spec 3.6) and its completion back into
/// PL2. Block-harness form: the composed CPU instead routes
/// through `DvmParticipantCL`, which also merges the local
/// barrier source and separates completions by origin. Call
/// after the sink helpers; last bind wins. The
/// sink auto-completion caller moves to the ack sink so the
/// PL2 completion callee keeps exactly one calling action.
/// The completion port is shared with local barriers: PL2
/// ignores completions with no live DVM for the tid, so a
/// composition that also needs the completion elsewhere
/// must fan it out before this bind. Likewise, rebinding
/// `dvm_ic_flush_req` or `perm_upgrade_req` to a real
/// participant/adapter must move the matching sink
/// completion caller to `PL2AckSinkCL`.
pub fn bind_pl2_dvm_tlbi<
    const NUM_SETS: usize,
    const ASSOC: usize,
    const NUM_MSHRS: usize,
    const MAX_W: usize,
    const NUM_WB: usize,
    const NUM_NC: usize,
    const PUSH_DEPTH: usize,
    const N_RD: usize,
    const L2_LAT: usize,
    const RESP_SLOTS: usize,
    const NUM_CLUSTERS: usize,
    const NUM_BANKS: usize,
    const SETS_PER_BANK: usize,
    const NUM_SUBBANKS: usize,
    const TAG_ROWS: usize,
    const NUM_ORDER: usize,
    const NT: usize,
>(
    dut: &ratchet::CompHandle<
        PL2CacheCL<
            NUM_SETS,
            ASSOC,
            NUM_MSHRS,
            MAX_W,
            NUM_WB,
            NUM_NC,
            PUSH_DEPTH,
            N_RD,
            L2_LAT,
            RESP_SLOTS,
            NUM_CLUSTERS,
            NUM_BANKS,
            SETS_PER_BANK,
            NUM_SUBBANKS,
            TAG_ROWS,
            NUM_ORDER,
        >,
    >,
    tlbi: &ratchet::CompHandle<crate::cl::tlbi_controller::TlbiControllerCL<NT>>,
    sink: &ratchet::CompHandle<PL2ServiceSinkCL>,
    ack_sink: &ratchet::CompHandle<PL2AckSinkCL>,
) {
    ratchet::bind(
        &mut sink.borrow_mut().dvm_tlbi_complete_out,
        ack_sink,
        PL2AckSinkCL::dvm_tlbi_complete_in_ref(),
    );
    ratchet::bind(
        &mut dut.borrow_mut().dvm_tlbi_req,
        tlbi,
        crate::cl::tlbi_controller::TlbiControllerCL::<NT>::tlbi_req_ref(),
    );
    ratchet::bind(
        &mut tlbi.borrow_mut().tlbi_complete,
        dut,
        PL2CacheCL::<
            NUM_SETS,
            ASSOC,
            NUM_MSHRS,
            MAX_W,
            NUM_WB,
            NUM_NC,
            PUSH_DEPTH,
            N_RD,
            L2_LAT,
            RESP_SLOTS,
            NUM_CLUSTERS,
            NUM_BANKS,
            SETS_PER_BANK,
            NUM_SUBBANKS,
            TAG_ROWS,
            NUM_ORDER,
        >::dvm_tlbi_complete_ref(),
    );
}

/// Bind every PL2 service output to a boundary sink (see
/// `PL2ServiceSinkCL`). Block tests use this full helper;
/// compositions that route ICache/MMU requests into PL2 and
/// deliver async faults to a recorder bind the real consumers
/// for those outputs and use `bind_pl2_service_sink_residual`
/// for the rest.
pub fn bind_pl2_service_sink<
    const NUM_SETS: usize,
    const ASSOC: usize,
    const NUM_MSHRS: usize,
    const MAX_W: usize,
    const NUM_WB: usize,
    const NUM_NC: usize,
    const PUSH_DEPTH: usize,
    const N_RD: usize,
    const L2_LAT: usize,
    const RESP_SLOTS: usize,
    const NUM_CLUSTERS: usize,
    const NUM_BANKS: usize,
    const SETS_PER_BANK: usize,
    const NUM_SUBBANKS: usize,
    const TAG_ROWS: usize,
    const NUM_ORDER: usize,
>(
    dut: &ratchet::CompHandle<
        PL2CacheCL<
            NUM_SETS,
            ASSOC,
            NUM_MSHRS,
            MAX_W,
            NUM_WB,
            NUM_NC,
            PUSH_DEPTH,
            N_RD,
            L2_LAT,
            RESP_SLOTS,
            NUM_CLUSTERS,
            NUM_BANKS,
            SETS_PER_BANK,
            NUM_SUBBANKS,
            TAG_ROWS,
            NUM_ORDER,
        >,
    >,
    sink: &ratchet::CompHandle<PL2ServiceSinkCL>,
) {
    let mut d = dut.borrow_mut();
    ratchet::bind(
        &mut d.ic_mem_resp,
        sink,
        PL2ServiceSinkCL::ic_mem_resp_in_ref(),
    );
    ratchet::bind(
        &mut d.mmu_pl2_resp,
        sink,
        PL2ServiceSinkCL::mmu_pl2_resp_in_ref(),
    );
    ratchet::bind(
        &mut d.mmu_pl2_ad_resp,
        sink,
        PL2ServiceSinkCL::mmu_pl2_ad_resp_in_ref(),
    );
    ratchet::bind(
        &mut d.ic_prefetch_push,
        sink,
        PL2ServiceSinkCL::ic_prefetch_push_in_ref(),
    );
    ratchet::bind(
        &mut d.ipf_feedback,
        sink,
        PL2ServiceSinkCL::ipf_feedback_in_ref(),
    );
    ratchet::bind(
        &mut d.dpf_feedback,
        sink,
        PL2ServiceSinkCL::dpf_feedback_in_ref(),
    );
    ratchet::bind(
        &mut d.order_done,
        sink,
        PL2ServiceSinkCL::order_done_in_ref(),
    );
    ratchet::bind(
        &mut d.async_fault,
        sink,
        PL2ServiceSinkCL::async_fault_in_ref(),
    );
    ratchet::bind(
        &mut d.l1d_undrained_probe,
        sink,
        PL2ServiceSinkCL::undrained_probe_in_ref(),
    );
    ratchet::bind(
        &mut d.bridge_undrained_probe,
        sink,
        PL2ServiceSinkCL::undrained_probe_in_ref(),
    );
    ratchet::bind(
        &mut d.snoop_inv_req,
        sink,
        PL2ServiceSinkCL::snoop_inv_req_in_ref(),
    );
    ratchet::bind(
        &mut d.ic_inv_req,
        sink,
        PL2ServiceSinkCL::ic_inv_req_in_ref(),
    );
    ratchet::bind(
        &mut d.release_event,
        sink,
        PL2ServiceSinkCL::release_event_in_ref(),
    );
    ratchet::bind(
        &mut d.ext_snoop_resp,
        sink,
        PL2ServiceSinkCL::ext_snoop_resp_in_ref(),
    );
    ratchet::bind(
        &mut d.pl2_return_hint,
        sink,
        PL2ServiceSinkCL::return_hint_in_ref(),
    );
    ratchet::bind(
        &mut d.chi_txn_req,
        sink,
        PL2ServiceSinkCL::chi_txn_req_in_ref(),
    );
    ratchet::bind(
        &mut d.warm_shutdown_done,
        sink,
        PL2ServiceSinkCL::warm_shutdown_done_in_ref(),
    );
    drop(d);
    bind_pl2_perm_dvm_sink(dut, sink);
    let mut sk = sink.borrow_mut();
    ratchet::bind(
        &mut sk.snoop_inv_ack_out,
        dut,
        PL2CacheCL::<
            NUM_SETS,
            ASSOC,
            NUM_MSHRS,
            MAX_W,
            NUM_WB,
            NUM_NC,
            PUSH_DEPTH,
            N_RD,
            L2_LAT,
            RESP_SLOTS,
            NUM_CLUSTERS,
            NUM_BANKS,
            SETS_PER_BANK,
            NUM_SUBBANKS,
            TAG_ROWS,
            NUM_ORDER,
        >::snoop_inv_ack_ref(),
    );
    ratchet::bind(
        &mut sk.ic_inv_ack_out,
        dut,
        PL2CacheCL::<
            NUM_SETS,
            ASSOC,
            NUM_MSHRS,
            MAX_W,
            NUM_WB,
            NUM_NC,
            PUSH_DEPTH,
            N_RD,
            L2_LAT,
            RESP_SLOTS,
            NUM_CLUSTERS,
            NUM_BANKS,
            SETS_PER_BANK,
            NUM_SUBBANKS,
            TAG_ROWS,
            NUM_ORDER,
        >::ic_inv_ack_ref(),
    );
    ratchet::bind(
        &mut sk.release_ack_out,
        dut,
        PL2CacheCL::<
            NUM_SETS,
            ASSOC,
            NUM_MSHRS,
            MAX_W,
            NUM_WB,
            NUM_NC,
            PUSH_DEPTH,
            N_RD,
            L2_LAT,
            RESP_SLOTS,
            NUM_CLUSTERS,
            NUM_BANKS,
            SETS_PER_BANK,
            NUM_SUBBANKS,
            TAG_ROWS,
            NUM_ORDER,
        >::release_ack_ref(),
    );
}

/// Bind only the residual PL2 service outputs: order-cut
/// completion starts sunk (counted) and the composed CPU
/// rebinds it to the LSQ order consumer (last bind wins).
/// ICache/MMU
/// service responses, the ICache prefetch push, prefetch feedback
/// and the async-fault output are bound by the composition to
/// their real consumers.
pub fn bind_pl2_service_sink_residual<
    const NUM_SETS: usize,
    const ASSOC: usize,
    const NUM_MSHRS: usize,
    const MAX_W: usize,
    const NUM_WB: usize,
    const NUM_NC: usize,
    const PUSH_DEPTH: usize,
    const N_RD: usize,
    const L2_LAT: usize,
    const RESP_SLOTS: usize,
    const NUM_CLUSTERS: usize,
    const NUM_BANKS: usize,
    const SETS_PER_BANK: usize,
    const NUM_SUBBANKS: usize,
    const TAG_ROWS: usize,
    const NUM_ORDER: usize,
>(
    dut: &ratchet::CompHandle<
        PL2CacheCL<
            NUM_SETS,
            ASSOC,
            NUM_MSHRS,
            MAX_W,
            NUM_WB,
            NUM_NC,
            PUSH_DEPTH,
            N_RD,
            L2_LAT,
            RESP_SLOTS,
            NUM_CLUSTERS,
            NUM_BANKS,
            SETS_PER_BANK,
            NUM_SUBBANKS,
            TAG_ROWS,
            NUM_ORDER,
        >,
    >,
    sink: &ratchet::CompHandle<PL2ServiceSinkCL>,
    ack_sink: &ratchet::CompHandle<PL2AckSinkCL>,
) {
    let mut d = dut.borrow_mut();
    ratchet::bind(
        &mut d.order_done,
        sink,
        PL2ServiceSinkCL::order_done_in_ref(),
    );
    // Return hints stay sunk until the LSQ early-wakeup port is
    // wired; a hint never completes a load (spec 4.2), so
    // sinking it is functionally exact.
    ratchet::bind(
        &mut d.pl2_return_hint,
        sink,
        PL2ServiceSinkCL::return_hint_in_ref(),
    );
    // Warm-shutdown done starts sunk; the composed CPU
    // rebinds it to `SnoopPortCL`, which deactivates the
    // wire only after PL2 quiescence (spec 6.4).
    ratchet::bind(
        &mut d.warm_shutdown_done,
        sink,
        PL2ServiceSinkCL::warm_shutdown_done_in_ref(),
    );
    drop(d);
    // Permission upgrade and DVM participants start
    // auto-granted/auto-completed by the sink; the composed
    // CPU rebinds the DVM participants to the real
    // TLBI/ICache/BTB through its origin-tracking adapter
    // and the permission upgrade to the TXREQ CleanUnique
    // transaction in `SnoopPortCL` (last bind wins, sink
    // completion callers move to the ack sink). The seam
    // contract the wire adapter drives is on
    // `PermUpgradeReq`.
    bind_pl2_perm_dvm_sink(dut, sink);
    // The composition routes real snoop acknowledgments; the
    // sink ack callers self-sink so every caller is bound.
    let mut sk = sink.borrow_mut();
    ratchet::bind(
        &mut sk.snoop_inv_ack_out,
        ack_sink,
        PL2AckSinkCL::snoop_inv_ack_in_ref(),
    );
    ratchet::bind(
        &mut sk.ic_inv_ack_out,
        ack_sink,
        PL2AckSinkCL::ic_inv_ack_in_ref(),
    );
    ratchet::bind(
        &mut sk.release_ack_out,
        ack_sink,
        PL2AckSinkCL::release_ack_in_ref(),
    );
}
