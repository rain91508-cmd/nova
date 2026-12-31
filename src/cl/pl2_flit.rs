//! CHI-E.b flit encoding + NC platform endpoint map for the PL2
//! RN-F (PL2 spec sections 1.5, 5, 6, 7.2; ADR-0007, ADR-0008;
//! DCache spec slice C). The control plane stays in
//! `pl2_chi.rs`; this module is its wire form and the platform
//! address-map seam the NC engine classifies against. It is a
//! separate module so parallel slices in `pl2_chi.rs` do not
//! collide with the encoding tables.
//!
//! Slice A (below the credit bank): the snoop wire adapter
//! `ChiSnoopWire` -- RXSNP decode into the PL2 external-snoop
//! seam, TXRSP/TXDAT encode of the completion, and link-credit
//! gating in both directions (spec 5.1-5.3), driven from
//! `SnoopPortCL` in the composed CPU. The TXREQ slice extends
//! the same adapter with outbound transaction issue (TXREQ
//! queue, TxnID allocation, RetryAck/PCrd handling) and
//! RXRSP/RXDAT transaction intake (Comp/DBID/receipt/separate
//! response and CompData beats) under the same credit and
//! link-state rules (spec 5.1-5.2).
//! All four named adapter residues are landed: DVM flits
//! route to the `ExtDvmReq` seam under the in-profile
//! payload packing below and complete as SnpResp Resp=I
//! (no SnpDVMOpResp opcode exists in CHI); SnpPreferUnique
//! (incl. Fwd) presents `prefer_unique_grant` true and PL2
//! decides Shared/Unique at its decision point; the link
//! deactivation handshake (5.1/6.4) is the `LinkState`
//! machine below -- a deactivate request stops new offers
//! (new snoops and DVM parts refused `LinkDeactivating`)
//! and drains accepted work, live DVM identities included,
//! to `Down`; and the endpoint map below is wired into
//! the `PL2CacheCL` NC scheduler (acceptance classifies
//! each NC span against it, an unmapped span keeps the
//! exact `pure::endpoint_key` fallback, a mapped span
//! carries its home node and width cap into issue;
//! configuring the map is PL2-side state, independent of
//! link state, refused counted only while NC work is
//! live). Warm-shutdown ordering (6.4) is sequenced above
//! this adapter: `SnoopPortCL` requests PL2 quiescence
//! (stop offers, drain, clean dirty, withdraw copies)
//! while the link stays `Active` and deactivates here
//! only on PL2 done; this handshake then guarantees no
//! new offers plus drain of accepted wire work.
//! Platform binding (7.2): `ChiSnoopWire` carries bound
//! `ChiLinkWidths` (production by default); a
//! `ChiPlatformBinding` installs local/home/cap/widths
//! atomically while the link is down and idle, and every
//! wire encode/decode, the TxnID allocator and the issue
//! target/address checks then use the bound widths.
//! Address space (spec 0/2.1): REQ/SNP flits carry the
//! CHI-E.b NS bit (0 Secure, 1 Non-secure); every port
//! form carries it as `space`, the duplicate-transaction
//! rule keys on (space, line), endpoint ranges classify
//! per space, and a DVM flit with NS set refuses (DVM
//! carries no address space in this profile).
//! Residue (named): none in this adapter; the remaining
//! B3 residue lives outside it (see the landing record).

pub use crate::cl::pl2_chi::{ChiReqOp, SnoopOp};
use crate::cl::pl2_chi::{CohState, SnoopReq, TxChannel, PRODUCTION_PROFILE};
use ratchet::ClTrace;

/// Purity seam (Ratchet section 2): helpers a CL body may call
/// are spelled `pure::...` and checked here or in a
/// `#[cl_pure]` impl. Type re-exports only, per the checker.
#[ratchet::cl_pure]
pub mod pure {
    pub use super::{
        ChiDatOp, ChiLinkWidths, ChiPlatformBinding, ChiReqOp, ChiRspOp, ChiSnoopWire, DatFlit,
        EndpointHit, EndpointMap, EndpointRange, FlitError, LinkState, Packer, ReqFlit, RespErr,
        RspFlit, SnoopOp, SnpFlit, Unpacker, WireDvmReq, WireDvmResp, WireTxnDone, WireTxnReq,
    };
    use super::{CohState, WireError};

    /// Stable numeric code for the port error log.
    pub fn wire_error_code(e: WireError) -> u8 {
        match e {
            WireError::BadFlit => 1,
            WireError::LinkDown => 2,
            WireError::LinkBusy => 3,
            WireError::WrongTarget => 4,
            WireError::DuplicateSnoop => 5,
            WireError::NoSnoopSlot => 6,
            WireError::RxCreditExhausted => 7,
            WireError::UnsupportedDvm => 8,
            WireError::UnexpectedLcrdReturn => 9,
            WireError::UnexpectedRxRsp => 10,
            WireError::UnexpectedRxDat => 11,
            WireError::UnknownSnoopResp => 12,
            WireError::TxQueueFull => 13,
            WireError::UnknownTxn => 14,
            WireError::DuplicateTxn => 15,
            WireError::NoTxnSlot => 16,
            WireError::UnsupportedOp => 17,
            WireError::DuplicateBeat => 18,
            WireError::DuplicateResp => 19,
            WireError::ProtocolError => 20,
            WireError::WrongSource => 21,
            WireError::DuplicateDvm => 22,
            WireError::NoDvmSlot => 23,
            WireError::UnknownDvmResp => 24,
            WireError::LinkDeactivating => 25,
        }
    }

    /// Resp field (3 bits): bit 2 is PassDirty, bits 1:0 name
    /// the state (I=00, SC=01, UC/UD=10, SD=11). The encoding
    /// cannot distinguish a retained UD from UC without
    /// PassDirty; the flit carries the raw code so pack/unpack
    /// stays exact.
    pub fn encode_resp(state: CohState, pass_dirty: bool) -> u8 {
        let base = match state {
            CohState::Invalid => 0b000,
            CohState::SharedClean => 0b001,
            CohState::UniqueClean | CohState::UniqueDirty => 0b010,
            CohState::SharedDirty => 0b011,
        };
        if pass_dirty {
            base | 0b100
        } else {
            base
        }
    }

    /// DataID for a full-line beat under F = 32: DataID names
    /// the 16-byte chunk, so the two 32-byte beats are 0b00
    /// and 0b10.
    pub fn beat_data_id(beat: usize) -> Option<u8> {
        match beat {
            0 => Some(0b00),
            1 => Some(0b10),
            _ => None,
        }
    }

    /// Inverse of `encode_resp`: state plus PassDirty. Plain
    /// 0b010 reads UniqueClean (a retained UniqueDirty shares
    /// the code without PassDirty); 0b110 is UniqueDirty with
    /// dirty responsibility passing.
    pub fn decode_resp(code: u8) -> Option<(CohState, bool)> {
        let pass_dirty = code & 0b100 != 0;
        let state = match (code & 0b011, pass_dirty) {
            (0b000, _) => CohState::Invalid,
            (0b001, _) => CohState::SharedClean,
            (0b010, true) => CohState::UniqueDirty,
            (0b010, false) => CohState::UniqueClean,
            (0b011, _) => CohState::SharedDirty,
            _ => return None,
        };
        Some((state, pass_dirty))
    }
}
pub use pure::{beat_data_id, decode_resp, encode_resp};

/// Refusals from the encoding and endpoint-map layer. A refused
/// flit or NC target is a protocol/fault outcome, never a
/// truncated transfer or a widened access.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub enum FlitError {
    BadFlit,
    /// A DVM snoop under a TxnID width below 10 bits: the
    /// in-profile DVM payload packing (`fwd_txn[9:0]`, see
    /// `SnpFlit::dvm`) cannot fit, so encode/decode refuse
    /// by name rather than truncate the payload.
    DvmTxnWidthTooNarrow,
    BadEndpointMap,
    UnsupportedNcTarget,
    LinkCreditExhausted,
}

// ------------------------------------------- flit encoding (5.1/5.2, Q3a)
//
// Wire form for the six channels of section 5.1 (TXREQ/TXRSP/
// TXDAT out, RXRSP/RXDAT/RXSNP in; REQ/RSP/DAT/SNP flit kinds).
// Opcode values, the Resp/RespErr/Size/MemAttr encodings and the
// Order values are the CHI-E.b encodings. The production field
// widths are the Q3a profile bound in PRODUCTION_PROFILE
// (NodeID 7, TxnID 10, DBID 10, PA 50, F = 32 data bytes per
// beat, 2 beats per line); `ChiLinkWidths` re-binds the four
// platform widths (section 7.2) and the plain encode/decode
// forms delegate to the production binding byte-identically.
// The packed bit positions are the Nova link profile: fields are
// packed LSB-first in declaration order into 64-bit words and
// reserved bits must be zero. Section 7.2 leaves the link
// configuration to the platform, so bit positions re-bind at
// fabric integration exactly as the ID widths do; no field,
// opcode or encoding value changes with that re-binding.
//
// Encode rejects any field that does not fit its width; decode
// rejects an unknown opcode and any nonzero reserved bit. A
// refused flit is a protocol error, never a truncated transfer.

/// Link-profile field widths (Q3a, section 7.2).
pub const NODE_ID_BITS: u32 = PRODUCTION_PROFILE.node_id_bits;
pub const TXN_ID_BITS: u32 = PRODUCTION_PROFILE.txn_id_bits;
pub const DBID_BITS: u32 = PRODUCTION_PROFILE.dbid_bits;
pub const PA_BITS: u32 = PRODUCTION_PROFILE.pa_width;

/// Platform-bound CHI link field widths (section 7.2: the
/// platform binds NodeID/TxnID/DBID/PA widths at fabric
/// integration). `PRODUCTION` is the Q3a profile binding the
/// plain encode/decode forms use; a platform binding may
/// narrow or widen each field within its legal range as long
/// as every packed flit still fits its fixed word budget
/// (REQ/SNP two words, RSP one word, DAT header one word).
/// Binding changes field positions only: no field, opcode or
/// encoding value changes, and a value that does not fit its
/// bound width refuses rather than truncates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct ChiLinkWidths {
    pub node_id_bits: u32,
    pub txn_id_bits: u32,
    pub dbid_bits: u32,
    pub pa_bits: u32,
}

#[ratchet::cl_pure]
impl ChiLinkWidths {
    /// The Q3a production profile widths (NodeID 7, TxnID 10,
    /// DBID 10, PA 50).
    pub const PRODUCTION: Self = ChiLinkWidths {
        node_id_bits: NODE_ID_BITS,
        txn_id_bits: TXN_ID_BITS,
        dbid_bits: DBID_BITS,
        pa_bits: PA_BITS,
    };
    /// Legal binding: NodeID 1..=11, TxnID 8..=12, DBID
    /// 8..=12 and PA 32..=52 bits, and every packed flit
    /// within its word budget (REQ <= 128, RSP <= 64, DAT
    /// header <= 64, SNP <= 128 bits). Within the legal
    /// ranges only the REQ budget can overflow (RSP peaks at
    /// exactly 64, DAT header at 61, SNP at 121); all four
    /// budgets are checked regardless, so a range change
    /// cannot silently unbound a flit.
    pub fn validate(self) -> Result<(), FlitError> {
        if self.node_id_bits < 1
            || self.node_id_bits > 11
            || self.txn_id_bits < 8
            || self.txn_id_bits > 12
            || self.dbid_bits < 8
            || self.dbid_bits > 12
            || self.pa_bits < 32
            || self.pa_bits > 52
            || pure::ChiLinkWidths::req_bits(self) > 128
            || pure::ChiLinkWidths::rsp_bits(self) > 64
            || pure::ChiLinkWidths::dat_header_bits(self) > 64
            || pure::ChiLinkWidths::snp_bits(self) > 128
        {
            return Err(FlitError::BadFlit);
        }
        Ok(())
    }
    /// Packed REQ size: QoS 4 + Tgt/Src/Return NodeID +
    /// TxnID/ReturnTxnID + Opcode 7 + Addr PA + Size 3 +
    /// Order 2 + MemAttr 5 + AllowRetry 1 + PCrdType 4 +
    /// ExpCompAck 1 + Excl 1 + NS 1
    /// = 29 + 3*NodeID + 2*TxnID + PA.
    pub fn req_bits(self) -> u32 {
        29u32
            .wrapping_add(3u32.wrapping_mul(self.node_id_bits))
            .wrapping_add(2u32.wrapping_mul(self.txn_id_bits))
            .wrapping_add(self.pa_bits)
    }
    /// Packed RSP size: QoS 4 + Tgt/Src NodeID + TxnID +
    /// Opcode 5 + Resp 3 + RespErr 2 + DBID + PCrdType 4
    /// = 18 + 2*NodeID + TxnID + DBID.
    pub fn rsp_bits(self) -> u32 {
        18u32
            .wrapping_add(2u32.wrapping_mul(self.node_id_bits))
            .wrapping_add(self.txn_id_bits)
            .wrapping_add(self.dbid_bits)
    }
    /// Packed DAT header size (the byte-enable and data
    /// words are fixed): QoS 4 + Tgt/Src NodeID + TxnID +
    /// Opcode 4 + Resp 3 + RespErr 2 + DBID + DataID 2
    /// = 15 + 2*NodeID + TxnID + DBID.
    pub fn dat_header_bits(self) -> u32 {
        15u32
            .wrapping_add(2u32.wrapping_mul(self.node_id_bits))
            .wrapping_add(self.txn_id_bits)
            .wrapping_add(self.dbid_bits)
    }
    /// Packed SNP size: QoS 4 + Tgt/Src/Fwd NodeID +
    /// TxnID/FwdTxnID + Opcode 5 + Addr PA + RetToSrc 1 +
    /// DoNotGoToSD 1 + NS 1
    /// = 12 + 3*NodeID + 2*TxnID + PA.
    pub fn snp_bits(self) -> u32 {
        12u32
            .wrapping_add(3u32.wrapping_mul(self.node_id_bits))
            .wrapping_add(2u32.wrapping_mul(self.txn_id_bits))
            .wrapping_add(self.pa_bits)
    }
    fn mask(bits: u32) -> u64 {
        if bits >= 64 {
            u64::MAX
        } else {
            1u64.wrapping_shl(bits).wrapping_sub(1)
        }
    }
    /// NodeID field mask under this binding.
    pub fn node_mask(self) -> u64 {
        pure::ChiLinkWidths::mask(self.node_id_bits)
    }
    /// TxnID field mask under this binding.
    pub fn txn_mask(self) -> u64 {
        pure::ChiLinkWidths::mask(self.txn_id_bits)
    }
    /// DBID field mask under this binding.
    pub fn dbid_mask(self) -> u64 {
        pure::ChiLinkWidths::mask(self.dbid_bits)
    }
    /// PA field mask under this binding.
    pub fn pa_mask(self) -> u64 {
        pure::ChiLinkWidths::mask(self.pa_bits)
    }
    /// Whether `node` fits the bound NodeID width.
    pub fn fits_node(self, node: u16) -> bool {
        (node as u64) & !pure::ChiLinkWidths::node_mask(self) == 0
    }
    /// Whether `txn` fits the bound TxnID width.
    pub fn fits_txn(self, txn: u16) -> bool {
        (txn as u64) & !pure::ChiLinkWidths::txn_mask(self) == 0
    }
    /// Whether `dbid` fits the bound DBID width.
    pub fn fits_dbid(self, dbid: u16) -> bool {
        (dbid as u64) & !pure::ChiLinkWidths::dbid_mask(self) == 0
    }
    /// Whether `pa` fits the bound PA width.
    pub fn fits_pa(self, pa: u64) -> bool {
        pa & !pure::ChiLinkWidths::pa_mask(self) == 0
    }
}

/// One platform binding of this RN-F link (section 7.2):
/// the local and home node identities, the per-channel link
/// credit capacity and the bound field widths. `DEFAULT`
/// is the production binding (local 1, home 0, cap 8,
/// production widths) the wire adapter powers up with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct ChiPlatformBinding {
    pub local_node: u16,
    pub home_node: u16,
    pub cap: u8,
    pub widths: ChiLinkWidths,
}

#[ratchet::cl_pure]
impl ChiPlatformBinding {
    /// Production binding: local node 1, home node 0,
    /// credit cap 8, production widths.
    pub const DEFAULT: Self = ChiPlatformBinding {
        local_node: 1,
        home_node: 0,
        cap: 8,
        widths: ChiLinkWidths::PRODUCTION,
    };
    /// Legal binding: widths legal, both node identities
    /// fit the bound NodeID width, local and home are
    /// distinct nodes, and the credit cap is 1..=8.
    pub fn validate(self) -> Result<(), FlitError> {
        pure::ChiLinkWidths::validate(self.widths)?;
        if !pure::ChiLinkWidths::fits_node(self.widths, self.local_node)
            || !pure::ChiLinkWidths::fits_node(self.widths, self.home_node)
            || self.local_node == self.home_node
            || self.cap < 1
            || self.cap > 8
        {
            return Err(FlitError::BadFlit);
        }
        Ok(())
    }
}

/// CHI Order field values used by this RN-F (6.2): no order for
/// an independent normal-NC access, Endpoint Order for an
/// ordered device/IO stream.
pub const CHI_ORDER_NONE: u8 = 0b00;
pub const CHI_ORDER_ENDPOINT: u8 = 0b11;
/// MemAttr bit positions (CHI-E.b): Allocate, Cacheable, Device,
/// EWA, SnpAttr.
pub const MEM_ATTR_ALLOCATE: u8 = 1 << 0;
pub const MEM_ATTR_CACHEABLE: u8 = 1 << 1;
pub const MEM_ATTR_DEVICE: u8 = 1 << 2;
pub const MEM_ATTR_EWA: u8 = 1 << 3;
pub const MEM_ATTR_SNP_ATTR: u8 = 1 << 4;
/// Snoop opcode with no SnoopOp form in this control plane:
/// link-credit return and the DVM snoop (routed by the
/// `ChiSnoopWire` DVM path, spec 5.3).
pub const REQ_OP_LCRD_RETURN: u8 = 0x00;
pub const SNP_OP_LCRD_RETURN: u8 = 0x00;
pub const SNP_OP_DVM: u8 = 0x0D;
/// Highest DVM operation code in the payload packing below
/// (mirrors `pl2_cache::DVM_OP_SYNC`; this module does not
/// import the cache).
pub const DVM_OP_MAX: u8 = 4;
/// Thread-id width in the DVM payload packing: `tid` rides
/// `fwd_txn[9:4]`, so an encode with `tid >= 64` refuses.
pub const DVM_TID_BITS: u32 = 6;

#[ratchet::cl_pure]
impl ChiReqOp {
    /// CHI-E.b REQ opcode (7 bits).
    pub fn opcode(self) -> u8 {
        match self {
            ChiReqOp::ReadClean => 0x02,
            ChiReqOp::ReadNoSnp => 0x04,
            ChiReqOp::PCrdReturn => 0x05,
            ChiReqOp::ReadUnique => 0x07,
            ChiReqOp::CleanShared => 0x08,
            ChiReqOp::CleanInvalid => 0x09,
            ChiReqOp::MakeInvalid => 0x0A,
            ChiReqOp::CleanUnique => 0x0B,
            ChiReqOp::MakeUnique => 0x0C,
            ChiReqOp::Evict => 0x0D,
            ChiReqOp::WriteCleanFull => 0x17,
            ChiReqOp::WriteBackFull => 0x1B,
            ChiReqOp::WriteNoSnpPtl => 0x1C,
            ChiReqOp::WriteNoSnpFull => 0x1D,
        }
    }
    pub fn from_opcode(code: u8) -> Option<Self> {
        Some(match code {
            0x02 => ChiReqOp::ReadClean,
            0x04 => ChiReqOp::ReadNoSnp,
            0x05 => ChiReqOp::PCrdReturn,
            0x07 => ChiReqOp::ReadUnique,
            0x08 => ChiReqOp::CleanShared,
            0x09 => ChiReqOp::CleanInvalid,
            0x0A => ChiReqOp::MakeInvalid,
            0x0B => ChiReqOp::CleanUnique,
            0x0C => ChiReqOp::MakeUnique,
            0x0D => ChiReqOp::Evict,
            0x17 => ChiReqOp::WriteCleanFull,
            0x1B => ChiReqOp::WriteBackFull,
            0x1C => ChiReqOp::WriteNoSnpPtl,
            0x1D => ChiReqOp::WriteNoSnpFull,
            _ => return None,
        })
    }
    /// Requests with a write-data phase gated on a DBID response
    /// (5.2): copyback/eviction-clean and uncached writes.
    pub fn expects_dbid(self) -> bool {
        match self {
            ChiReqOp::WriteCleanFull
            | ChiReqOp::WriteBackFull
            | ChiReqOp::WriteNoSnpPtl
            | ChiReqOp::WriteNoSnpFull => true,
            _ => false,
        }
    }
}

#[ratchet::cl_pure]
impl SnoopOp {
    /// CHI-E.b SNP opcode (5 bits). `fwd` selects the forward
    /// variant where CHI-E.b defines one; `None` where it does
    /// not (SnoopOp::Query, SnoopOp::CleanShared, SnoopOp::CleanInvalid, SnoopOp::MakeInvalid and
    /// the stash forms have no forward variant).
    pub fn opcode(self, fwd: bool) -> Option<u8> {
        Some(match (self, fwd) {
            (SnoopOp::Shared, false) => 0x01,
            (SnoopOp::Shared, true) => 0x11,
            (SnoopOp::Clean, false) => 0x02,
            (SnoopOp::Clean, true) => 0x12,
            (SnoopOp::Once, false) => 0x03,
            (SnoopOp::Once, true) => 0x13,
            (SnoopOp::NotSharedDirty, false) => 0x04,
            (SnoopOp::NotSharedDirty, true) => 0x14,
            (SnoopOp::UniqueStash, false) => 0x05,
            (SnoopOp::MakeInvalidStash, false) => 0x06,
            (SnoopOp::Unique, false) => 0x07,
            (SnoopOp::Unique, true) => 0x17,
            (SnoopOp::CleanShared, false) => 0x08,
            (SnoopOp::CleanInvalid, false) => 0x09,
            (SnoopOp::MakeInvalid, false) => 0x0A,
            (SnoopOp::StashUnique, false) => 0x0B,
            (SnoopOp::StashShared, false) => 0x0C,
            (SnoopOp::Query, false) => 0x10,
            (SnoopOp::PreferUnique, false) => 0x15,
            (SnoopOp::PreferUnique, true) => 0x16,
            _ => return None,
        })
    }
    /// Inverse of `opcode`. Link-credit return (0x00) and the
    /// DVM snoop (0x0D) have no SnoopOp form and return `None`.
    pub fn from_opcode(code: u8) -> Option<(Self, bool)> {
        Some(match code {
            0x01 => (SnoopOp::Shared, false),
            0x02 => (SnoopOp::Clean, false),
            0x03 => (SnoopOp::Once, false),
            0x04 => (SnoopOp::NotSharedDirty, false),
            0x05 => (SnoopOp::UniqueStash, false),
            0x06 => (SnoopOp::MakeInvalidStash, false),
            0x07 => (SnoopOp::Unique, false),
            0x08 => (SnoopOp::CleanShared, false),
            0x09 => (SnoopOp::CleanInvalid, false),
            0x0A => (SnoopOp::MakeInvalid, false),
            0x0B => (SnoopOp::StashUnique, false),
            0x0C => (SnoopOp::StashShared, false),
            0x10 => (SnoopOp::Query, false),
            0x11 => (SnoopOp::Shared, true),
            0x12 => (SnoopOp::Clean, true),
            0x13 => (SnoopOp::Once, true),
            0x14 => (SnoopOp::NotSharedDirty, true),
            0x15 => (SnoopOp::PreferUnique, false),
            0x16 => (SnoopOp::PreferUnique, true),
            0x17 => (SnoopOp::Unique, true),
            _ => return None,
        })
    }
}

/// RSP messages this RN-F sends or receives (5.1/5.2/5.3).
/// TagMatch, Persist/CompPersist, StashDone and CompCMO are not
/// in the PL2 profile and decode as protocol errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub enum ChiRspOp {
    RespLCrdReturn,
    SnpResp,
    CompAck,
    RetryAck,
    Comp,
    CompDBIDResp,
    DBIDResp,
    PCrdGrant,
    ReadReceipt,
    SnpRespFwded,
    RespSepData,
    DBIDRespOrd,
}

#[ratchet::cl_pure]
impl ChiRspOp {
    /// CHI-E.b RSP opcode (5 bits).
    pub fn opcode(self) -> u8 {
        match self {
            ChiRspOp::RespLCrdReturn => 0x0,
            ChiRspOp::SnpResp => 0x1,
            ChiRspOp::CompAck => 0x2,
            ChiRspOp::RetryAck => 0x3,
            ChiRspOp::Comp => 0x4,
            ChiRspOp::CompDBIDResp => 0x5,
            ChiRspOp::DBIDResp => 0x6,
            ChiRspOp::PCrdGrant => 0x7,
            ChiRspOp::ReadReceipt => 0x8,
            ChiRspOp::SnpRespFwded => 0x9,
            ChiRspOp::RespSepData => 0xB,
            ChiRspOp::DBIDRespOrd => 0xE,
        }
    }
    pub fn from_opcode(code: u8) -> Option<Self> {
        Some(match code {
            0x0 => ChiRspOp::RespLCrdReturn,
            0x1 => ChiRspOp::SnpResp,
            0x2 => ChiRspOp::CompAck,
            0x3 => ChiRspOp::RetryAck,
            0x4 => ChiRspOp::Comp,
            0x5 => ChiRspOp::CompDBIDResp,
            0x6 => ChiRspOp::DBIDResp,
            0x7 => ChiRspOp::PCrdGrant,
            0x8 => ChiRspOp::ReadReceipt,
            0x9 => ChiRspOp::SnpRespFwded,
            0xB => ChiRspOp::RespSepData,
            0xE => ChiRspOp::DBIDRespOrd,
            _ => return None,
        })
    }
    /// Responses that carry a DBID the requester must retain for
    /// the data phase (5.2), including the ordered form an
    /// ordered write stream waits for (6.2).
    pub fn carries_dbid(self) -> bool {
        match self {
            ChiRspOp::CompDBIDResp | ChiRspOp::DBIDResp | ChiRspOp::DBIDRespOrd => true,
            _ => false,
        }
    }
    /// Ordering indications for an ordered stream (6.2): a read
    /// receipt (or ChiRspOp::RespSepData) and a DBID response. Neither
    /// completes the operation by itself.
    pub fn is_ordering_indication(self) -> bool {
        match self {
            ChiRspOp::ReadReceipt
            | ChiRspOp::RespSepData
            | ChiRspOp::CompDBIDResp
            | ChiRspOp::DBIDResp
            | ChiRspOp::DBIDRespOrd => true,
            _ => false,
        }
    }
}

/// DAT messages this RN-F sends or receives (5.1/5.2/5.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub enum ChiDatOp {
    DataLCrdReturn,
    SnpRespData,
    CopyBackWrData,
    NonCopyBackWrData,
    CompData,
    SnpRespDataPtl,
    SnpRespDataFwded,
    WriteDataCancel,
    DataSepResp,
    NCBWrDataCompAck,
}

#[ratchet::cl_pure]
impl ChiDatOp {
    /// CHI-E.b DAT opcode (4 bits).
    pub fn opcode(self) -> u8 {
        match self {
            ChiDatOp::DataLCrdReturn => 0x0,
            ChiDatOp::SnpRespData => 0x1,
            ChiDatOp::CopyBackWrData => 0x2,
            ChiDatOp::NonCopyBackWrData => 0x3,
            ChiDatOp::CompData => 0x4,
            ChiDatOp::SnpRespDataPtl => 0x5,
            ChiDatOp::SnpRespDataFwded => 0x6,
            ChiDatOp::WriteDataCancel => 0x7,
            ChiDatOp::DataSepResp => 0xB,
            ChiDatOp::NCBWrDataCompAck => 0xC,
        }
    }
    pub fn from_opcode(code: u8) -> Option<Self> {
        Some(match code {
            0x0 => ChiDatOp::DataLCrdReturn,
            0x1 => ChiDatOp::SnpRespData,
            0x2 => ChiDatOp::CopyBackWrData,
            0x3 => ChiDatOp::NonCopyBackWrData,
            0x4 => ChiDatOp::CompData,
            0x5 => ChiDatOp::SnpRespDataPtl,
            0x6 => ChiDatOp::SnpRespDataFwded,
            0x7 => ChiDatOp::WriteDataCancel,
            0xB => ChiDatOp::DataSepResp,
            0xC => ChiDatOp::NCBWrDataCompAck,
            _ => return None,
        })
    }
}

/// RespErr field (2 bits). EXOK is the exclusive-monitor verdict
/// an NC LR/SC returns in `exok` (6.3); DERR/NDERR are the data
/// and non-data error forms.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub enum RespErr {
    Ok,
    ExOk,
    DataError,
    NonDataError,
}

#[ratchet::cl_pure]
impl RespErr {
    pub fn code(self) -> u8 {
        match self {
            RespErr::Ok => 0b00,
            RespErr::ExOk => 0b01,
            RespErr::DataError => 0b10,
            RespErr::NonDataError => 0b11,
        }
    }
    pub fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            0b00 => RespErr::Ok,
            0b01 => RespErr::ExOk,
            0b10 => RespErr::DataError,
            0b11 => RespErr::NonDataError,
            _ => return None,
        })
    }
}

/// Size field (3 bits): log2 of the transfer byte count, 1..64.
pub fn encode_size(bytes: usize) -> Option<u8> {
    if bytes == 0 || bytes > 64 || !bytes.is_power_of_two() {
        return None;
    }
    Some(bytes.trailing_zeros() as u8)
}

pub fn decode_size(code: u8) -> Option<usize> {
    if code > 6 {
        return None;
    }
    Some(1usize << code)
}

/// MemAttr for an uncached transfer (6.1): SnpAttr, Cacheable,
/// Allocate and EWA are 0; Device is 1 except for normal NC
/// (memory type 001). `None` for the cacheable type and for
/// invalid memory types, which never reach the NC bridge.
pub fn nc_mem_attr(memory_type: u8) -> Option<u8> {
    match memory_type {
        0b001 => Some(0),
        0b010 | 0b101 | 0b111 => Some(MEM_ATTR_DEVICE),
        _ => None,
    }
}

// Packed-word helpers. `put` range-checks every field; `get`
// reads it back; `finish` proves the reserved tail is zero.
#[derive(Clone, Copy)]
pub struct Packer<const N: usize> {
    words: [u64; N],
    pos: u32,
}

#[ratchet::cl_pure]
impl<const N: usize> Packer<N> {
    pub fn new() -> Self {
        Packer {
            words: [0; N],
            pos: 0,
        }
    }
    pub fn put_step(self, value: u64, bits: u32) -> Result<Self, FlitError> {
        let mut p = self;
        if bits < 64 && value.wrapping_shr(bits) != 0 {
            return Err(FlitError::BadFlit);
        }
        let word = p.pos.wrapping_div(64) as usize;
        let shift = p.pos.wrapping_rem(64);
        if word >= N {
            return Err(FlitError::BadFlit);
        }
        p.words[word] |= value.wrapping_shl(shift);
        if shift.wrapping_add(bits) > 64 {
            if word.wrapping_add(1) >= N {
                return Err(FlitError::BadFlit);
            }
            p.words[word.wrapping_add(1)] |= value.wrapping_shr(64u32.wrapping_sub(shift));
        }
        p.pos = p.pos.wrapping_add(bits);
        Ok(p)
    }
    pub fn put_bool_step(self, value: bool) -> Result<Self, FlitError> {
        pure::Packer::<N>::put_step(self, value as u64, 1)
    }
}

#[derive(Clone, Copy)]
pub struct Unpacker<const N: usize> {
    words: [u64; N],
    pos: u32,
}

#[ratchet::cl_pure]
impl<const N: usize> Unpacker<N> {
    pub fn new(words: [u64; N]) -> Self {
        Unpacker { words, pos: 0 }
    }
    pub fn get_step(self, bits: u32) -> (Self, u64) {
        let mut u = self;
        let word = u.pos.wrapping_div(64) as usize;
        let shift = u.pos.wrapping_rem(64);
        let mut value = if word < N {
            u.words[word].wrapping_shr(shift)
        } else {
            0
        };
        if shift.wrapping_add(bits) > 64 && word.wrapping_add(1) < N {
            value |= u.words[word.wrapping_add(1)].wrapping_shl(64u32.wrapping_sub(shift));
        }
        u.pos = u.pos.wrapping_add(bits);
        let value = if bits >= 64 {
            value
        } else {
            value & 1u64.wrapping_shl(bits).wrapping_sub(1)
        };
        (u, value)
    }
    pub fn get_bool_step(self) -> (Self, bool) {
        let (u, v) = pure::Unpacker::<N>::get_step(self, 1);
        (u, v != 0)
    }
    pub fn finish_step(self) -> Result<(), FlitError> {
        let mut pos = self.pos;
        while pos < (N as u32).wrapping_mul(64) {
            let word = pos.wrapping_div(64) as usize;
            let shift = pos.wrapping_rem(64);
            if self.words[word].wrapping_shr(shift) != 0 {
                return Err(FlitError::BadFlit);
            }
            pos = (word as u32).wrapping_add(1).wrapping_mul(64);
        }
        Ok(())
    }
}

/// REQ flit (TXREQ): acquisition, permission, copyback,
/// eviction, maintenance, uncached transfer, protocol-credit
/// return and link-credit return (5.1). `return_node` /
/// `return_txn` name the ChiRspOp::CompAck target where the flow requires
/// one; `pcrd_type` is the granted protocol-credit type on a
/// retry (AllowRetry = 0) or a PCrdReturn (5.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct ReqFlit {
    pub ns: bool,
    pub qos: u8,
    pub tgt_node: u16,
    pub src_node: u16,
    pub txn_id: u16,
    pub return_node: u16,
    pub return_txn: u16,
    pub opcode: u8,
    pub addr: u64,
    pub size: u8,
    pub order: u8,
    pub mem_attr: u8,
    pub allow_retry: bool,
    pub pcrd_type: u8,
    pub exp_comp_ack: bool,
    pub excl: bool,
}

#[ratchet::cl_pure]
impl ReqFlit {
    pub fn lcrd_return(src_node: u16, tgt_node: u16) -> Self {
        ReqFlit {
            ns: false,
            qos: 0,
            tgt_node,
            src_node,
            txn_id: 0,
            return_node: 0,
            return_txn: 0,
            opcode: 0x00,
            addr: 0,
            size: 0,
            order: CHI_ORDER_NONE,
            mem_attr: 0,
            allow_retry: false,
            pcrd_type: 0,
            exp_comp_ack: false,
            excl: false,
        }
    }
    /// Interpret the raw opcode; `None` cannot occur on a flit
    /// that passed encode/decode validation.
    pub fn op(self) -> Option<ChiReqOp> {
        pure::ChiReqOp::from_opcode(self.opcode)
    }
    pub fn is_lcrd_return(self) -> bool {
        self.opcode == REQ_OP_LCRD_RETURN
    }
    /// Encode under the production widths; a bound wire
    /// uses `encode_with` with its platform widths.
    pub fn encode(self) -> Result<[u64; 2], FlitError> {
        pure::ReqFlit::encode_with(self, ChiLinkWidths::PRODUCTION)
    }
    /// Encode under platform-bound `widths` (section 7.2):
    /// the widths must be legal and every field must fit its
    /// bound width; a field that does not fit refuses, never
    /// truncates. Field order is the production order.
    pub fn encode_with(self, widths: ChiLinkWidths) -> Result<[u64; 2], FlitError> {
        pure::ChiLinkWidths::validate(widths)?;
        if self.size > 6
            || self.order > 0b11
            || (self.opcode != REQ_OP_LCRD_RETURN
                && pure::ChiReqOp::from_opcode(self.opcode).is_none())
        {
            return Err(FlitError::BadFlit);
        }
        let p = pure::Packer::<2>::new();
        let p = pure::Packer::<2>::put_step(p, self.qos as u64, 4)?;
        let p = pure::Packer::<2>::put_step(p, self.tgt_node as u64, widths.node_id_bits)?;
        let p = pure::Packer::<2>::put_step(p, self.src_node as u64, widths.node_id_bits)?;
        let p = pure::Packer::<2>::put_step(p, self.txn_id as u64, widths.txn_id_bits)?;
        let p = pure::Packer::<2>::put_step(p, self.return_node as u64, widths.node_id_bits)?;
        let p = pure::Packer::<2>::put_step(p, self.return_txn as u64, widths.txn_id_bits)?;
        let p = pure::Packer::<2>::put_step(p, self.opcode as u64, 7)?;
        let p = pure::Packer::<2>::put_step(p, self.addr, widths.pa_bits)?;
        let p = pure::Packer::<2>::put_step(p, self.size as u64, 3)?;
        let p = pure::Packer::<2>::put_step(p, self.order as u64, 2)?;
        let p = pure::Packer::<2>::put_step(p, self.mem_attr as u64, 5)?;
        let p = pure::Packer::<2>::put_bool_step(p, self.allow_retry)?;
        let p = pure::Packer::<2>::put_step(p, self.pcrd_type as u64, 4)?;
        let p = pure::Packer::<2>::put_bool_step(p, self.exp_comp_ack)?;
        let p = pure::Packer::<2>::put_bool_step(p, self.excl)?;
        let p = pure::Packer::<2>::put_bool_step(p, self.ns)?;
        Ok(p.words)
    }
    /// Decode under the production widths; a bound wire
    /// uses `decode_with` with its platform widths.
    pub fn decode(words: [u64; 2]) -> Result<Self, FlitError> {
        pure::ReqFlit::decode_with(words, ChiLinkWidths::PRODUCTION)
    }
    /// Decode under platform-bound `widths`: the exact
    /// inverse of `encode_with` under the same widths,
    /// reserved bits zero as in the production form.
    pub fn decode_with(words: [u64; 2], widths: ChiLinkWidths) -> Result<Self, FlitError> {
        pure::ChiLinkWidths::validate(widths)?;
        let u = pure::Unpacker::<2>::new(words);
        let (u, qos) = pure::Unpacker::<2>::get_step(u, 4);
        let (u, tgt_node) = pure::Unpacker::<2>::get_step(u, widths.node_id_bits);
        let (u, src_node) = pure::Unpacker::<2>::get_step(u, widths.node_id_bits);
        let (u, txn_id) = pure::Unpacker::<2>::get_step(u, widths.txn_id_bits);
        let (u, return_node) = pure::Unpacker::<2>::get_step(u, widths.node_id_bits);
        let (u, return_txn) = pure::Unpacker::<2>::get_step(u, widths.txn_id_bits);
        let (u, opcode) = pure::Unpacker::<2>::get_step(u, 7);
        let opcode = opcode as u8;
        if opcode != REQ_OP_LCRD_RETURN && pure::ChiReqOp::from_opcode(opcode).is_none() {
            return Err(FlitError::BadFlit);
        }
        let (u, addr) = pure::Unpacker::<2>::get_step(u, widths.pa_bits);
        let (u, size) = pure::Unpacker::<2>::get_step(u, 3);
        let (u, order) = pure::Unpacker::<2>::get_step(u, 2);
        let (u, mem_attr) = pure::Unpacker::<2>::get_step(u, 5);
        let (u, allow_retry) = pure::Unpacker::<2>::get_bool_step(u);
        let (u, pcrd_type) = pure::Unpacker::<2>::get_step(u, 4);
        let (u, exp_comp_ack) = pure::Unpacker::<2>::get_bool_step(u);
        let (u, excl) = pure::Unpacker::<2>::get_bool_step(u);
        let (u, ns) = pure::Unpacker::<2>::get_bool_step(u);
        pure::Unpacker::<2>::finish_step(u)?;
        if size > 6 {
            return Err(FlitError::BadFlit);
        }
        Ok(ReqFlit {
            ns,
            qos: qos as u8,
            tgt_node: tgt_node as u16,
            src_node: src_node as u16,
            txn_id: txn_id as u16,
            return_node: return_node as u16,
            return_txn: return_txn as u16,
            opcode,
            addr,
            size: size as u8,
            order: order as u8,
            mem_attr: mem_attr as u8,
            allow_retry,
            pcrd_type: pcrd_type as u8,
            exp_comp_ack,
            excl,
        })
    }
}

/// RSP flit (TXRSP out, RXRSP in): snoop response without data,
/// ChiRspOp::CompAck, completion, DBID, receipt, retry and protocol
/// credit (5.1/5.2). `dbid` is meaningful on the DBID-carrying
/// responses; `pcrd_type` on RetryAck/PCrdGrant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct RspFlit {
    pub qos: u8,
    pub tgt_node: u16,
    pub src_node: u16,
    pub txn_id: u16,
    pub op: ChiRspOp,
    pub resp: u8,
    pub resp_err: RespErr,
    pub dbid: u16,
    pub pcrd_type: u8,
}

#[ratchet::cl_pure]
impl RspFlit {
    pub fn lcrd_return(src_node: u16, tgt_node: u16) -> Self {
        RspFlit {
            qos: 0,
            tgt_node,
            src_node,
            txn_id: 0,
            op: ChiRspOp::RespLCrdReturn,
            resp: 0,
            resp_err: RespErr::Ok,
            dbid: 0,
            pcrd_type: 0,
        }
    }
    /// Encode under the production widths; a bound wire
    /// uses `encode_with` with its platform widths.
    pub fn encode(self) -> Result<u64, FlitError> {
        pure::RspFlit::encode_with(self, ChiLinkWidths::PRODUCTION)
    }
    /// Encode under platform-bound `widths` (section 7.2):
    /// the widths must be legal and every field must fit its
    /// bound width; a field that does not fit refuses, never
    /// truncates. Field order is the production order.
    pub fn encode_with(self, widths: ChiLinkWidths) -> Result<u64, FlitError> {
        pure::ChiLinkWidths::validate(widths)?;
        let p = pure::Packer::<1>::new();
        let p = pure::Packer::<1>::put_step(p, self.qos as u64, 4)?;
        let p = pure::Packer::<1>::put_step(p, self.tgt_node as u64, widths.node_id_bits)?;
        let p = pure::Packer::<1>::put_step(p, self.src_node as u64, widths.node_id_bits)?;
        let p = pure::Packer::<1>::put_step(p, self.txn_id as u64, widths.txn_id_bits)?;
        let p = pure::Packer::<1>::put_step(p, pure::ChiRspOp::opcode(self.op) as u64, 5)?;
        let p = pure::Packer::<1>::put_step(p, self.resp as u64, 3)?;
        let p = pure::Packer::<1>::put_step(p, pure::RespErr::code(self.resp_err) as u64, 2)?;
        let p = pure::Packer::<1>::put_step(p, self.dbid as u64, widths.dbid_bits)?;
        let p = pure::Packer::<1>::put_step(p, self.pcrd_type as u64, 4)?;
        Ok(p.words[0])
    }
    /// Decode under the production widths; a bound wire
    /// uses `decode_with` with its platform widths.
    pub fn decode(word: u64) -> Result<Self, FlitError> {
        pure::RspFlit::decode_with(word, ChiLinkWidths::PRODUCTION)
    }
    /// Decode under platform-bound `widths`: the exact
    /// inverse of `encode_with` under the same widths,
    /// reserved bits zero as in the production form.
    pub fn decode_with(word: u64, widths: ChiLinkWidths) -> Result<Self, FlitError> {
        pure::ChiLinkWidths::validate(widths)?;
        let u = pure::Unpacker::<1>::new([word]);
        let (u, qos) = pure::Unpacker::<1>::get_step(u, 4);
        let (u, tgt_node) = pure::Unpacker::<1>::get_step(u, widths.node_id_bits);
        let (u, src_node) = pure::Unpacker::<1>::get_step(u, widths.node_id_bits);
        let (u, txn_id) = pure::Unpacker::<1>::get_step(u, widths.txn_id_bits);
        let (u, opcode) = pure::Unpacker::<1>::get_step(u, 5);
        let op = match pure::ChiRspOp::from_opcode(opcode as u8) {
            Some(op) => op,
            None => return Err(FlitError::BadFlit),
        };
        let (u, resp) = pure::Unpacker::<1>::get_step(u, 3);
        let (u, err_code) = pure::Unpacker::<1>::get_step(u, 2);
        let resp_err = match pure::RespErr::from_code(err_code as u8) {
            Some(e) => e,
            None => return Err(FlitError::BadFlit),
        };
        let (u, dbid) = pure::Unpacker::<1>::get_step(u, widths.dbid_bits);
        let (u, pcrd_type) = pure::Unpacker::<1>::get_step(u, 4);
        pure::Unpacker::<1>::finish_step(u)?;
        Ok(RspFlit {
            qos: qos as u8,
            tgt_node: tgt_node as u16,
            src_node: src_node as u16,
            txn_id: txn_id as u16,
            op,
            resp: resp as u8,
            resp_err,
            dbid: dbid as u16,
            pcrd_type: pcrd_type as u8,
        })
    }
}

/// DAT flit (TXDAT out, RXDAT in): one F = 32-byte beat with its
/// byte enables. `txn_id` correlates read/snoop data; `dbid`
/// names the write buffer a DBID response granted (5.2).
/// Packed form: header word, byte-enable word, four data words.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct DatFlit {
    pub qos: u8,
    pub tgt_node: u16,
    pub src_node: u16,
    pub txn_id: u16,
    pub op: ChiDatOp,
    pub resp: u8,
    pub resp_err: RespErr,
    pub dbid: u16,
    pub data_id: u8,
    pub be: u32,
    pub data: [u64; 4],
}

#[ratchet::cl_pure]
impl DatFlit {
    pub fn lcrd_return(src_node: u16, tgt_node: u16) -> Self {
        DatFlit {
            qos: 0,
            tgt_node,
            src_node,
            txn_id: 0,
            op: ChiDatOp::DataLCrdReturn,
            resp: 0,
            resp_err: RespErr::Ok,
            dbid: 0,
            data_id: 0,
            be: 0,
            data: [0; 4],
        }
    }
    /// Encode under the production widths; a bound wire
    /// uses `encode_with` with its platform widths.
    pub fn encode(self) -> Result<[u64; 6], FlitError> {
        pure::DatFlit::encode_with(self, ChiLinkWidths::PRODUCTION)
    }
    /// Encode under platform-bound `widths` (section 7.2):
    /// the widths must be legal and every field must fit its
    /// bound width; a field that does not fit refuses, never
    /// truncates. Field order is the production order.
    pub fn encode_with(self, widths: ChiLinkWidths) -> Result<[u64; 6], FlitError> {
        pure::ChiLinkWidths::validate(widths)?;
        let p = pure::Packer::<1>::new();
        let p = pure::Packer::<1>::put_step(p, self.qos as u64, 4)?;
        let p = pure::Packer::<1>::put_step(p, self.tgt_node as u64, widths.node_id_bits)?;
        let p = pure::Packer::<1>::put_step(p, self.src_node as u64, widths.node_id_bits)?;
        let p = pure::Packer::<1>::put_step(p, self.txn_id as u64, widths.txn_id_bits)?;
        let p = pure::Packer::<1>::put_step(p, pure::ChiDatOp::opcode(self.op) as u64, 4)?;
        let p = pure::Packer::<1>::put_step(p, self.resp as u64, 3)?;
        let p = pure::Packer::<1>::put_step(p, pure::RespErr::code(self.resp_err) as u64, 2)?;
        let p = pure::Packer::<1>::put_step(p, self.dbid as u64, widths.dbid_bits)?;
        let p = pure::Packer::<1>::put_step(p, self.data_id as u64, 2)?;
        Ok([
            p.words[0],
            self.be as u64,
            self.data[0],
            self.data[1],
            self.data[2],
            self.data[3],
        ])
    }
    /// Decode under the production widths; a bound wire
    /// uses `decode_with` with its platform widths.
    pub fn decode(words: [u64; 6]) -> Result<Self, FlitError> {
        pure::DatFlit::decode_with(words, ChiLinkWidths::PRODUCTION)
    }
    /// Decode under platform-bound `widths`: the exact
    /// inverse of `encode_with` under the same widths,
    /// reserved bits zero as in the production form.
    pub fn decode_with(words: [u64; 6], widths: ChiLinkWidths) -> Result<Self, FlitError> {
        pure::ChiLinkWidths::validate(widths)?;
        let u = pure::Unpacker::<1>::new([words[0]]);
        let (u, qos) = pure::Unpacker::<1>::get_step(u, 4);
        let (u, tgt_node) = pure::Unpacker::<1>::get_step(u, widths.node_id_bits);
        let (u, src_node) = pure::Unpacker::<1>::get_step(u, widths.node_id_bits);
        let (u, txn_id) = pure::Unpacker::<1>::get_step(u, widths.txn_id_bits);
        let (u, opcode) = pure::Unpacker::<1>::get_step(u, 4);
        let op = match pure::ChiDatOp::from_opcode(opcode as u8) {
            Some(op) => op,
            None => return Err(FlitError::BadFlit),
        };
        let (u, resp) = pure::Unpacker::<1>::get_step(u, 3);
        let (u, err_code) = pure::Unpacker::<1>::get_step(u, 2);
        let resp_err = match pure::RespErr::from_code(err_code as u8) {
            Some(e) => e,
            None => return Err(FlitError::BadFlit),
        };
        let (u, dbid) = pure::Unpacker::<1>::get_step(u, widths.dbid_bits);
        let (u, data_id) = pure::Unpacker::<1>::get_step(u, 2);
        pure::Unpacker::<1>::finish_step(u)?;
        if words[1] >> 32 != 0 {
            return Err(FlitError::BadFlit);
        }
        Ok(DatFlit {
            qos: qos as u8,
            tgt_node: tgt_node as u16,
            src_node: src_node as u16,
            txn_id: txn_id as u16,
            op,
            resp: resp as u8,
            resp_err,
            dbid: dbid as u16,
            data_id: data_id as u8,
            be: words[1] as u32,
            data: [words[2], words[3], words[4], words[5]],
        })
    }
}

/// SNP flit (RXSNP in): snoop address, operation, source,
/// identity, forward target and control (5.1/5.3). The opcode
/// stays raw because link-credit return and the DVM snoop have
/// no SnoopOp form; `snoop_op` interprets the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct SnpFlit {
    pub ns: bool,
    pub qos: u8,
    pub tgt_node: u16,
    pub src_node: u16,
    pub txn_id: u16,
    pub opcode: u8,
    pub addr: u64,
    pub ret_to_src: bool,
    pub fwd_node: u16,
    pub fwd_txn: u16,
    pub do_not_go_to_sd: bool,
}

#[ratchet::cl_pure]
impl SnpFlit {
    pub fn lcrd_return(src_node: u16, tgt_node: u16) -> Self {
        SnpFlit {
            ns: false,
            qos: 0,
            tgt_node,
            src_node,
            txn_id: 0,
            opcode: SNP_OP_LCRD_RETURN,
            addr: 0,
            ret_to_src: false,
            fwd_node: 0,
            fwd_txn: 0,
            do_not_go_to_sd: false,
        }
    }
    /// Build a DVM snoop flit (spec 5.3). The Nova link
    /// profile packs the DVM payload into the SNP fields the
    /// operation does not otherwise use: `addr` is the
    /// operation address (VA or PA, profile PA width, no
    /// alignment rule), `fwd_txn[2:0]` is the operation,
    /// `fwd_txn[3]` the part (0 or 1) and `fwd_txn[9:4]` the
    /// thread id; `fwd_node`, `ret_to_src` and
    /// `do_not_go_to_sd` are reserved zero. Field positions
    /// re-bind at fabric integration like every packed
    /// position in this profile. An operation above
    /// `DVM_OP_MAX`, a part above 1 or a `tid` that does not
    /// fit `DVM_TID_BITS` refuses, never truncates.
    pub fn dvm(
        qos: u8,
        tgt_node: u16,
        src_node: u16,
        txn_id: u16,
        op: u8,
        part: u8,
        tid: usize,
        addr: u64,
    ) -> Result<Self, FlitError> {
        if op > DVM_OP_MAX || part > 1 || tid >= (1usize << DVM_TID_BITS) {
            return Err(FlitError::BadFlit);
        }
        Ok(SnpFlit {
            ns: false,
            qos,
            tgt_node,
            src_node,
            txn_id,
            opcode: SNP_OP_DVM,
            addr,
            ret_to_src: false,
            fwd_node: 0,
            fwd_txn: (op as u16) | ((part as u16) << 3) | ((tid as u16) << 4),
            do_not_go_to_sd: false,
        })
    }
    /// Decode the DVM payload `(op, part, tid)` under the
    /// packing above. `None` for a non-DVM flit, a nonzero
    /// reserved field or an operation above `DVM_OP_MAX`:
    /// each is a protocol refusal at intake, never a widened
    /// or truncated operation.
    pub fn dvm_payload(self) -> Option<(u8, u8, usize)> {
        if self.opcode != SNP_OP_DVM
            || self.fwd_node != 0
            || self.ret_to_src
            || self.do_not_go_to_sd
            || self.ns
            || self.fwd_txn >> 10 != 0
        {
            return None;
        }
        let op = (self.fwd_txn & 0x7) as u8;
        if op > DVM_OP_MAX {
            return None;
        }
        Some((
            op,
            ((self.fwd_txn >> 3) & 0x1) as u8,
            (self.fwd_txn >> 4) as usize,
        ))
    }
    /// Encode under the production widths; a bound wire
    /// uses `encode_with` with its platform widths.
    pub fn encode(self) -> Result<[u64; 2], FlitError> {
        pure::SnpFlit::encode_with(self, ChiLinkWidths::PRODUCTION)
    }
    /// Encode under platform-bound `widths` (section 7.2):
    /// the widths must be legal and every field must fit its
    /// bound width; a field that does not fit refuses, never
    /// truncates. Field order is the production order.
    pub fn encode_with(self, widths: ChiLinkWidths) -> Result<[u64; 2], FlitError> {
        pure::ChiLinkWidths::validate(widths)?;
        if self.opcode == SNP_OP_DVM && widths.txn_id_bits < 10 {
            return Err(FlitError::DvmTxnWidthTooNarrow);
        }
        let p = pure::Packer::<2>::new();
        let p = pure::Packer::<2>::put_step(p, self.qos as u64, 4)?;
        let p = pure::Packer::<2>::put_step(p, self.tgt_node as u64, widths.node_id_bits)?;
        let p = pure::Packer::<2>::put_step(p, self.src_node as u64, widths.node_id_bits)?;
        let p = pure::Packer::<2>::put_step(p, self.txn_id as u64, widths.txn_id_bits)?;
        let p = pure::Packer::<2>::put_step(p, self.opcode as u64, 5)?;
        let p = pure::Packer::<2>::put_step(p, self.addr, widths.pa_bits)?;
        let p = pure::Packer::<2>::put_bool_step(p, self.ret_to_src)?;
        let p = pure::Packer::<2>::put_step(p, self.fwd_node as u64, widths.node_id_bits)?;
        let p = pure::Packer::<2>::put_step(p, self.fwd_txn as u64, widths.txn_id_bits)?;
        let p = pure::Packer::<2>::put_bool_step(p, self.do_not_go_to_sd)?;
        let p = pure::Packer::<2>::put_bool_step(p, self.ns)?;
        Ok(p.words)
    }
    /// Decode under the production widths; a bound wire
    /// uses `decode_with` with its platform widths.
    pub fn decode(words: [u64; 2]) -> Result<Self, FlitError> {
        pure::SnpFlit::decode_with(words, ChiLinkWidths::PRODUCTION)
    }
    /// Decode under platform-bound `widths`: the exact
    /// inverse of `encode_with` under the same widths,
    /// reserved bits zero as in the production form.
    pub fn decode_with(words: [u64; 2], widths: ChiLinkWidths) -> Result<Self, FlitError> {
        pure::ChiLinkWidths::validate(widths)?;
        let u = pure::Unpacker::<2>::new(words);
        let (u, qos) = pure::Unpacker::<2>::get_step(u, 4);
        let (u, tgt_node) = pure::Unpacker::<2>::get_step(u, widths.node_id_bits);
        let (u, src_node) = pure::Unpacker::<2>::get_step(u, widths.node_id_bits);
        let (u, txn_id) = pure::Unpacker::<2>::get_step(u, widths.txn_id_bits);
        let (u, opcode) = pure::Unpacker::<2>::get_step(u, 5);
        let (u, addr) = pure::Unpacker::<2>::get_step(u, widths.pa_bits);
        let (u, ret_to_src) = pure::Unpacker::<2>::get_bool_step(u);
        let (u, fwd_node) = pure::Unpacker::<2>::get_step(u, widths.node_id_bits);
        let (u, fwd_txn) = pure::Unpacker::<2>::get_step(u, widths.txn_id_bits);
        let (u, do_not_go_to_sd) = pure::Unpacker::<2>::get_bool_step(u);
        let (u, ns) = pure::Unpacker::<2>::get_bool_step(u);
        pure::Unpacker::<2>::finish_step(u)?;
        // Unknown snoop opcodes are protocol errors; credit
        // return and DVM are the two non-SnoopOp forms.
        let opcode = opcode as u8;
        if opcode != SNP_OP_LCRD_RETURN
            && opcode != SNP_OP_DVM
            && pure::SnoopOp::from_opcode(opcode).is_none()
        {
            return Err(FlitError::BadFlit);
        }
        if opcode == SNP_OP_DVM && widths.txn_id_bits < 10 {
            return Err(FlitError::DvmTxnWidthTooNarrow);
        }
        Ok(SnpFlit {
            ns,
            qos: qos as u8,
            tgt_node: tgt_node as u16,
            src_node: src_node as u16,
            txn_id: txn_id as u16,
            opcode,
            addr,
            ret_to_src,
            fwd_node: fwd_node as u16,
            fwd_txn: fwd_txn as u16,
            do_not_go_to_sd,
        })
    }
}

impl SnpFlit {
    /// Build from a decoded snoop request. `None` when the
    /// operation has no forward variant but one was requested.
    pub fn from_snoop_req(qos: u8, tgt_node: u16, req: &SnoopReq) -> Option<Self> {
        let opcode = req.op.opcode(req.fwd.is_some())?;
        let (fwd_node, fwd_txn) = req.fwd.unwrap_or((0, 0));
        Some(SnpFlit {
            ns: req.key.space != 0,
            qos,
            tgt_node,
            src_node: req.src_node,
            txn_id: req.snoop_txn,
            opcode,
            addr: req.key.line_addr,
            ret_to_src: req.ret_to_src,
            fwd_node,
            fwd_txn,
            do_not_go_to_sd: false,
        })
    }
    pub fn snoop_op(&self) -> Option<(SnoopOp, bool)> {
        SnoopOp::from_opcode(self.opcode)
    }
    pub fn is_lcrd_return(&self) -> bool {
        self.opcode == SNP_OP_LCRD_RETURN
    }
    pub fn is_dvm(&self) -> bool {
        self.opcode == SNP_OP_DVM
    }
}

// ------------------------------------- NC platform endpoint map (1.5/6)
//
// The platform supplies node IDs, the address map and endpoint
// address ranges (1.5). Each range states its address space,
// snoopability, permitted width, exclusive support and order
// domain; the effective memory type stays separate. Lookup runs
// once at NC acceptance, off the cacheable common path: N range
// compares (50-bit) plus a select. At the default N = 16 that
// path is priced as an accept-cycle lookup whose result the
// slot consumes from the next cycle, so it never joins the
// load-return path (hw-design-guidelines merge-point rule).
//
// An address no range covers falls back to the pre-map seam
// behaviour, flagged `range: None`: normal NC orders by 4 KiB
// page, device/IO share one conservative domain. A platform
// range therefore only ever refines ordering; it cannot widen
// a transfer, and a snoopable range refuses the non-snoopable
// NC route outright (6.1: an NC type alone cannot authorize a
// non-snoopable route to a coherent alias).

/// One platform endpoint range: `[base, limit)` in one address
/// space, homed at `home_node`, ordered in `order_domain`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct EndpointRange {
    pub base: u64,
    pub limit: u64,
    pub space: u8,
    pub home_node: u16,
    pub order_domain: u16,
    /// Widest single transfer the endpoint permits, bytes.
    pub max_width: u8,
    pub snoopable: bool,
    pub excl_supported: bool,
    /// Normal-NC accesses to this range also take Endpoint
    /// Order; device/IO classes always do (6.2).
    pub force_endpoint_order: bool,
}

/// Result of classifying one NC transfer against the map.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct EndpointHit {
    /// Covering range index, or `None` on the fallback seam.
    pub range: Option<usize>,
    pub home_node: Option<u16>,
    /// Order domain identity before the ordering source is
    /// folded in: the range domain, the fallback page, or 0 for
    /// the single fallback device domain.
    pub order_domain: u64,
    /// Endpoint-record key (6.2): order domain plus ordering
    /// source (hart). Bit 63 tags a platform-mapped domain so
    /// it cannot alias a fallback page domain.
    pub endpoint_key: u64,
    pub chi_order: u8,
    pub device: bool,
    pub snoopable: bool,
    pub excl_supported: bool,
    /// Widest single transfer the endpoint permits, bytes
    /// (the slot-payload bound on the fallback seam). A
    /// partitionable normal-NC span wider than this issues
    /// as exact chunks no wider than the cap (6.1).
    pub max_width: u8,
}

#[ratchet::cl_pure]
impl EndpointHit {
    /// Same endpoint record: same domain and same ordering
    /// source. Ordered streams serialize on this relation (6.2).
    pub fn same_endpoint(&self, other: &EndpointHit) -> bool {
        self.endpoint_key == other.endpoint_key
    }
}

/// Cross-endpoint strong-IO order (6.2): an older strongly
/// ordered IO operation (memory types 010/111) blocks a younger
/// ordered IO operation from the same hart to a different
/// endpoint until completion. Same-endpoint order is the
/// Endpoint Order stream rule, not this one.
pub fn strong_io_cross_endpoint_blocks(
    older_memory_type: u8,
    younger_memory_type: u8,
    same_endpoint: bool,
) -> bool {
    let strong = |mt: u8| mt == 0b010 || mt == 0b111;
    !same_endpoint && strong(older_memory_type) && strong(younger_memory_type)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct EndpointMap<const N: usize = 16> {
    ranges: [Option<EndpointRange>; N],
}

impl<const N: usize> Default for EndpointMap<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> EndpointMap<N> {
    /// Host/TB form of `add_step` (production widths).
    pub fn add(&mut self, range: EndpointRange) -> Result<usize, FlitError> {
        self.add_with(range, ChiLinkWidths::PRODUCTION)
    }
    /// Host/TB form of `add_step_with`.
    pub fn add_with(
        &mut self,
        range: EndpointRange,
        widths: ChiLinkWidths,
    ) -> Result<usize, FlitError> {
        let (next, r) = self.add_step_with(range, widths);
        *self = next;
        r
    }
    /// Platform-install form of `add` (production widths).
    pub fn install(&mut self, range: EndpointRange) -> Result<usize, FlitError> {
        self.add(range)
    }
    /// Platform-install form of `add_with`: the range home
    /// (and limit) must fit the bound platform `widths`.
    pub fn install_with(
        &mut self,
        range: EndpointRange,
        widths: ChiLinkWidths,
    ) -> Result<usize, FlitError> {
        self.add_with(range, widths)
    }
}

#[ratchet::cl_pure]
impl<const N: usize> EndpointMap<N> {
    /// Empty map: every NC span classifies on the fallback
    /// seam, exactly the pre-map behaviour.
    pub const EMPTY: Self = EndpointMap { ranges: [None; N] };
    pub fn new() -> Self {
        EndpointMap { ranges: [None; N] }
    }
    pub fn range_count(&self) -> usize {
        let mut n = 0usize;
        let mut i = 0usize;
        while i < N {
            if self.ranges[i].is_some() {
                n += 1;
            }
            i += 1;
        }
        n
    }
    /// Install one platform range. Rejects an empty or wrapping
    /// range, a home node outside the profile, a width outside
    /// the 16-byte slot payload (7.2), and any overlap with a
    /// live range in the same address space: one address names
    /// one endpoint, so a range cannot split across records
    /// for one source (6.2).
    pub fn add_step(self, range: EndpointRange) -> (Self, Result<usize, FlitError>) {
        pure::EndpointMap::<N>::add_step_with(self, range, ChiLinkWidths::PRODUCTION)
    }
    /// Install one platform range under bound `widths`: as
    /// `add_step`, and in addition the widths must be legal,
    /// the home node must fit the bound NodeID width and the
    /// range limit must fit the bound PA width, so an
    /// installed range is always addressable on the bound
    /// link. Under production widths this is exactly the
    /// pre-binding `add_step` validation.
    pub fn add_step_with(
        self,
        range: EndpointRange,
        widths: ChiLinkWidths,
    ) -> (Self, Result<usize, FlitError>) {
        if let Err(_) = pure::ChiLinkWidths::validate(widths) {
            return (self, Err(FlitError::BadEndpointMap));
        }
        if range.space > 1
            || range.base >= range.limit
            || range.limit > (1u64 << widths.pa_bits)
            || !pure::ChiLinkWidths::fits_node(widths, range.home_node)
            || range.max_width == 0
            || range.max_width > 16
            || (range.max_width & (range.max_width - 1)) != 0
        {
            return (self, Err(FlitError::BadEndpointMap));
        }
        let mut slot = N;
        let mut i = 0usize;
        while i < N {
            if let Some(live) = self.ranges[i] {
                if live.space == range.space && range.base < live.limit && live.base < range.limit {
                    return (self, Err(FlitError::BadEndpointMap));
                }
            } else if slot == N {
                slot = i;
            }
            i += 1;
        }
        if slot == N {
            return (self, Err(FlitError::BadEndpointMap));
        }
        let mut next = self;
        next.ranges[slot] = Some(range);
        (next, Ok(slot))
    }
    /// Classify one NC transfer. Faults before any side effect
    /// (`UnsupportedNcTarget`) on a cacheable or invalid memory
    /// type, a transfer wider than the slot payload or the
    /// endpoint permits, a span crossing the range limit, an
    /// exclusive the endpoint does not support, and any NC
    /// route into a snoopable range (6.1).
    pub fn lookup(
        &self,
        space: u8,
        pa: u64,
        size: usize,
        memory_type: u8,
        excl: bool,
        hart: usize,
    ) -> Result<EndpointHit, FlitError> {
        pure::EndpointMap::<N>::classify(self, space, pa, size, memory_type, excl, hart, false)
    }
    /// Classify one logical NC span at acceptance (6.1/6.2).
    /// A partitionable span (normal NC, not exclusive, on a
    /// path that partitions) may exceed the endpoint width:
    /// issue chunks it at `max_width` within the one range.
    /// A device or exclusive span is one exact transfer, so
    /// a span wider than the endpoint permits faults. Every
    /// other rule is `lookup`'s: the whole span stays inside
    /// one range (a span crossing a limit, or entering a
    /// range from outside it, would split across endpoints
    /// and faults before any side effect), a snoopable range
    /// refuses the non-snoopable route, and an exclusive the
    /// endpoint does not support faults -- distinct from a
    /// monitor verdict of unsupported/lost (6.3), which only
    /// a supported exclusive can return.
    pub fn lookup_span(
        &self,
        space: u8,
        pa: u64,
        size: usize,
        memory_type: u8,
        excl: bool,
        hart: usize,
        partitionable: bool,
    ) -> Result<EndpointHit, FlitError> {
        pure::EndpointMap::<N>::classify(
            self,
            space,
            pa,
            size,
            memory_type,
            excl,
            hart,
            partitionable,
        )
    }
    fn classify(
        &self,
        space: u8,
        pa: u64,
        size: usize,
        memory_type: u8,
        excl: bool,
        hart: usize,
        partitionable: bool,
    ) -> Result<EndpointHit, FlitError> {
        let device = match memory_type {
            0b001 => false,
            0b010 | 0b101 | 0b111 => true,
            _ => return Err(FlitError::UnsupportedNcTarget),
        };
        // One exact transfer is bounded by the slot payload;
        // a partitionable logical span by one cache line.
        let size_cap = if partitionable { 64 } else { 16 };
        if size == 0 || size > size_cap || pa >= (1u64 << PA_BITS) {
            return Err(FlitError::UnsupportedNcTarget);
        }
        if pa > u64::MAX - size as u64 {
            return Err(FlitError::UnsupportedNcTarget);
        }
        let end = pa + size as u64;
        let hart_key = (hart as u64) & 0xFF;
        let mut i = 0usize;
        while i < N {
            let Some(range) = self.ranges[i] else {
                i += 1;
                continue;
            };
            if range.space != space {
                i += 1;
                continue;
            }
            if pa < range.base || pa >= range.limit {
                // A span entering a range from outside it
                // splits across endpoints (and into a
                // snoopable alias where the range is
                // snoopable): fault, never partition across.
                if pa < range.limit && range.base < end {
                    return Err(FlitError::UnsupportedNcTarget);
                }
                i += 1;
                continue;
            }
            // The whole span must stay inside the one range;
            // partitioning happens within it, never across
            // endpoints (6.1).
            if end > range.limit
                || range.snoopable
                || (!partitionable && size > range.max_width as usize)
                || (excl && !range.excl_supported)
            {
                return Err(FlitError::UnsupportedNcTarget);
            }
            let chi_order = if device || range.force_endpoint_order {
                CHI_ORDER_ENDPOINT
            } else {
                CHI_ORDER_NONE
            };
            return Ok(EndpointHit {
                range: Some(i),
                home_node: Some(range.home_node),
                order_domain: range.order_domain as u64,
                endpoint_key: (1u64 << 63) | ((range.order_domain as u64) << 8) | hart_key,
                chi_order,
                device,
                snoopable: false,
                excl_supported: range.excl_supported,
                max_width: range.max_width,
            });
        }
        // Fallback seam: normal NC by page so independent ranges
        // overlap; device/IO one conservative domain. Exclusive
        // support is the system monitor's verdict, not refused
        // here (6.3 keeps unsupported distinct from a fault).
        let order_domain = if device { 0 } else { pa >> 12 };
        Ok(EndpointHit {
            range: None,
            home_node: None,
            order_domain,
            endpoint_key: (order_domain << 8) | hart_key,
            chi_order: if device {
                CHI_ORDER_ENDPOINT
            } else {
                CHI_ORDER_NONE
            },
            device,
            snoopable: false,
            excl_supported: true,
            max_width: 16,
        })
    }
}

// ------------------------------------------- link credits (5.1/5.2)
//
// One credit per flit buffer per channel, channels independent
// so a full REQ queue cannot block a snoop response or ChiRspOp::CompAck
// (5.1). TX credits are consumed at send and replenished by
// the peer's LCrdReturn flits; RX credits are the capacity
// this RN-F grants the peer, consumed as flits arrive and
// returned (an LCrdReturn owed) as slots free. RXSNP capacity
// is granted only for available snoop slots (5.3); the caller
// sizes `cap` and calls `rx_return` on slot release. Protocol
// credits (RetryAck/ChiRspOp::PCrdGrant) are separate and stay in the
// transaction tracker (5.2).

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub enum RxChannel {
    Rsp,
    Dat,
    Snp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct LinkCreditBank {
    tx: [u8; 3],
    rx: [u8; 3],
    cap: u8,
}

impl LinkCreditBank {
    pub fn new(cap: u8) -> Self {
        LinkCreditBank {
            tx: [cap; 3],
            rx: [cap; 3],
            cap,
        }
    }
    fn tx_slot(&mut self, ch: TxChannel) -> &mut u8 {
        &mut self.tx[ch as usize]
    }
    fn rx_slot(&mut self, ch: RxChannel) -> &mut u8 {
        &mut self.rx[ch as usize]
    }
    pub fn tx_available(&self, ch: TxChannel) -> u8 {
        self.tx[ch as usize]
    }
    pub fn rx_available(&self, ch: RxChannel) -> u8 {
        self.rx[ch as usize]
    }
    /// Consume one TX link credit at send (5.2). Exhaustion is
    /// backpressure, not a dropped flit.
    pub fn consume_tx(&mut self, ch: TxChannel) -> Result<(), FlitError> {
        let slot = self.tx_slot(ch);
        if *slot == 0 {
            return Err(FlitError::LinkCreditExhausted);
        }
        *slot -= 1;
        Ok(())
    }
    /// The peer returned one TX credit (LCrdReturn received).
    /// Grants past the cap are clamped: a surplus return cannot
    /// manufacture capacity the peer never buffered.
    pub fn grant_tx(&mut self, ch: TxChannel) {
        let cap = self.cap;
        let slot = self.tx_slot(ch);
        *slot = (*slot + 1).min(cap);
    }
    /// A flit arrived on an RX channel, consuming the credit
    /// this RN-F granted for it. Arrival without credit is a
    /// protocol error by the peer.
    pub fn on_rx_flit(&mut self, ch: RxChannel) -> Result<(), FlitError> {
        let slot = self.rx_slot(ch);
        if *slot == 0 {
            return Err(FlitError::LinkCreditExhausted);
        }
        *slot -= 1;
        Ok(())
    }
    /// A receive slot freed: one credit returns to the peer.
    /// Returns true when an LCrdReturn flit is owed on that
    /// channel (the credit was actually outstanding).
    pub fn rx_return(&mut self, ch: RxChannel) -> bool {
        let cap = self.cap;
        let slot = self.rx_slot(ch);
        if *slot >= cap {
            return false;
        }
        *slot += 1;
        true
    }
}

// ------------------------------------- wire adapter (5.1-5.3, slice A + TXREQ)
//
// `ChiSnoopWire` is the RN-F link adapter. Snoop path:
// RXSNP flits decode into the PL2 external-snoop seam
// (`ExtSnoopReq` shape, mirrored here so this module does not
// import the cache), the DUT completion encodes onto TXRSP
// (ChiRspOp::SnpResp / ChiRspOp::SnpRespFwded) or TXDAT (two F = 32-byte
// ChiDatOp::SnpRespData / ChiDatOp::SnpRespDataFwded beats, plus ChiRspOp::SnpRespFwded to
// the home when data forwards), and the link-credit bank
// gates both directions. Channel independence (5.1) is
// structural: TXRSP and TXDAT have separate queues and credit
// pools, so an exhausted TXDAT pool holds data beats without
// blocking a snoop response, and vice versa.
//
// Credit rules (5.1-5.3):
// - RXSNP capacity is granted only for available snoop slots:
//   the link cap is clamped to the eight DUT snoop slots, an
//   arrival consumes one granted credit, and the credit
//   returns (a pulse the platform turns into LCRDV) only when
//   the slot frees, which is after the completion's TX flits
//   have secured queue storage -- capacity for every required
//   destination is secured before the data source is
//   relinquished (5.3). A refused flit (bad encoding, wrong
//   target, duplicate identity, malformed or unjoinable DVM
//   part) frees its slot at once, so its credit returns
//   immediately; an arrival with no granted credit is a peer
//   protocol error and returns nothing. A DVM identity
//   returns the first part's credit on acceptance (the
//   identity slot is the secured storage, so even a
//   one-credit link can carry both parts) and holds the
//   joining part's credit until the completion secures
//   TXRSP storage and frees the identity, returning it
//   exactly once per identity.
// - TX flits consume one credit of their channel at send;
//   exhaustion is backpressure (the flit stays queued, never
//   dropped). The peer replenishes TXRSP/TXDAT credits with
//   LCrdReturn flits on RXRSP/RXDAT, consumed by `rx_rsp` /
//   `rx_dat` beside transaction intake; TXREQ credits return
//   as LCRDV pulses (`grant_tx_req_credit`), since this RN-F
//   has no RXREQ channel to carry an LCrdReturn flit. An
//   LCrdReturn on RXSNP is unexpected (no TXSNP channel) and
//   is a protocol error.
// - RXRSP/RXDAT arrivals consume one granted credit of their
//   channel and return it (an owed LCRDV pulse) once the
//   flit is consumed into transaction-slot state or refused;
//   the slot is the sink secured before capacity returns
//   (3.4). A down link and a credit overrun consume none.
// - Link state (5.1/6.4): `Down -> Active -> Deactivating
//   -> Down`. Traffic is accepted only in its applicable
//   state. A deactivate request in `Active` enters
//   `Deactivating` (never an immediate refusal): new TXREQ
//   issue and new RXSNP acceptance stop (refused counted as
//   backpressure / protocol refusal), while accepted work
//   drains -- queued TX flits send, live-transaction
//   RXRSP/RXDAT responses and LCrdReturns are accepted,
//   already-accepted snoop completions encode, completions
//   pop. RXRSP/RXDAT forms other than LCrdReturn all name a
//   live transaction slot, so none can create a new
//   obligation during the drain by construction. When live
//   snoops, live transactions, all TX queues and the done
//   queue are empty and owed RX credit returns are flushed,
//   the link transitions to `Down` and counts one completed
//   deactivation. Deactivate in `Down` is idempotent;
//   deactivate in `Deactivating` is already-in-progress
//   (`LinkBusy`, counted, no duplicate). Activate is legal
//   only from `Down` and resets the credit bank to the
//   configured cap with owed returns cleared: `Down` is
//   reachable only drained (or initial/configured idle), so
//   no live identity can be stranded by construction.
//   Configure stays `Down` + idle only. Channel independence
//   is preserved through the drain: each TX queue sends
//   under its own credit pool, so a stalled channel never
//   blocks another channel's drain. Warm-shutdown
//   ordering (6.4) is sequenced by `SnoopPortCL` + the PL2
//   sequencer above this adapter; this handshake is the
//   final link-deactivation step.
//
// Outbound transactions (5.1/5.2): `issue_txn` allocates a
// unique TxnID and slot and queues the TXREQ flit for the
// modelled forms (ReadClean/ReadUnique allocate,
// CleanUnique/MakeUnique permission, CleanShared/
// CleanInvalid/MakeInvalid/Evict maintenance,
// WriteCleanFull/WriteBackFull copyback with a DBID data
// phase, and exact-size ReadNoSnp/WriteNoSnpFull/
// WriteNoSnpPtl under 6.1-6.3). A live same-line
// transaction refuses a second
// issue (`DuplicateTxn`): CHI hazard rules serialize one
// key, and the caller holds the request. Completion is
// exactly once through `pop_completion`; the slot and TxnID
// are retained until the completion pops and any CompAck /
// PCrdReturn has secured TX queue storage, so a late or
// duplicate response can never alias a new owner. Final
// permission comes from the returned Resp state and dirty
// transfer, never the request opcode (5.1). A CleanUnique
// issued for the PL2 permission seam carries its
// `upgrade_id` in the slot and completion, so the port
// returns exactly one grant echoing it; generic issue
// carries zero and completes as a state report.
//
// Identity (5.2): a snoop is identified on the wire by
// (src_node, txn_id); the adapter allocates the DUT-internal
// `snoop_id` (never the release sentinel, unique among live
// snoops) and retains src/fwd identity until the completion
// encodes. A second live snoop with the same wire identity is
// a protocol error; the original is retained.
//
// DVM (5.3): both parts of a DVM snoop route to the PL2
// `ExtDvmReq` seam (mirrored here as `WireDvmReq`) with no
// tag lookup in the adapter; the participant starts only
// after both parts arrive, in the DUT. The adapter tracks
// up to `WIRE_DVM_SLOTS` live DVM identities by
// (src_node, txn_id): the two parts must agree on operation,
// thread and address, a duplicate part or a mismatched
// second part refuses counted with its credit returned and
// the original retained, and a fifth concurrent identity
// refuses the same way. `dvm_id` allocates from the snoop
// identity space (never the release sentinel, unique among
// live snoops and DVM operations), so the two seams can
// never alias. Completion is one TXRSP SnpResp with Resp=I
// to the source (CHI has no SnpDVMOpResp opcode), queued
// all-or-nothing against TXRSP storage: queue-full retains
// the identity for retry, an unknown, duplicate, incomplete
// or operation-mismatched completion refuses counted and
// retains any live identity.
//
// Forward variants: the DUT seam carries no forward target,
// so the adapter presents `ret_to_src || fwd` to the DUT --
// the snoop decision's data obligation is identical either
// way -- and owns the destination choice at encode time.
// SnpPreferUnique (incl. the forward variant) presents
// `prefer_unique_grant` true: the Unique action is
// permitted/preferred by the requester. PL2 makes the final
// Shared/Unique choice at its decision point from L1
// presence and held-write/upgrade activity, protecting
// active local use; the wire counts the encoded outcome
// form (final Invalid = Unique action, retained Shared =
// Shared action). `do_not_go_to_sd` is forwarded on the seam
// request and the DUT performs the suppression (retained
// SharedClean, dirty data transfers); the counter below
// now counts a DUT final state that violates it.
// RetToSrc=0 suppression is honored at the wire: clean data
// for the SnoopOp::Unique family with no forward target is suppressed
// to a SnpResp; dirty data always transfers.

/// DUT snoop slots the RXSNP credit grant is bounded by (5.3,
/// 7.2: eight slots).
pub const WIRE_SNOOP_SLOTS: usize = 8;
/// Live DVM identities the adapter tracks (5.3; mirrors the
/// four PL2 DVM slots, so a fifth concurrent DVM refuses at
/// the wire instead of queueing past the DUT bound).
pub const WIRE_DVM_SLOTS: usize = 4;
/// TX queue storage secured before a snoop slot frees (5.3).
/// Sized for every live snoop's worst case (1 RSP + 2 DAT)
/// with headroom for CompAck-class RSP traffic.
pub const WIRE_TX_RSP_DEPTH: usize = 16;
pub const WIRE_TX_DAT_DEPTH: usize = 32;
/// Default platform binding until the platform map supplies
/// node IDs and link capacity (1.5/7.2): node 1, cap 8.
pub const WIRE_DEFAULT_NODE: u16 = 1;
pub const WIRE_DEFAULT_CAP: u8 = 8;
/// Outbound transaction slots (spec 5.2 identity map). 128
/// live TXREQ transactions bound the adapter; the PL2 MSHR pool
/// remains the demand-side limiter and issue backpressures on
/// `NoTxnSlot` rather than dropping a request.
pub const WIRE_TXN_SLOTS: usize = 128;
/// TXREQ queue storage: one queued flit per live transaction
/// worst case (issue or retry), secured before issue accepts.
pub const WIRE_TX_REQ_DEPTH: usize = 64;
/// Completion queue: one exactly-once completion per live
/// transaction; a slot is retained until its completion pops,
/// so this queue cannot overflow.
pub const WIRE_DONE_DEPTH: usize = 64;
/// Critical-beat bypass queue (spec 3.4): early-delivery
/// events drain one per cycle into PL2 and arrive at most
/// one per RXDAT/RXRSP intake, so a shallow queue covers
/// the common case; overflow drops the event counted and
/// the demand settles at completion (never a lost result).
pub const WIRE_CRIT_DEPTH: usize = 8;
/// Default home node until the platform map supplies node IDs
/// (1.5/7.2).
pub const WIRE_DEFAULT_HOME: u16 = 0;

/// CHI link state (5.1): `Down` accepts no traffic,
/// `Active` accepts all applicable traffic, `Deactivating`
/// accepts only drain traffic for already-accepted work
/// (queued TX sends, live-transaction responses, accepted
/// snoop completions, credit returns) until it reaches
/// `Down`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub enum LinkState {
    Down,
    Active,
    Deactivating,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub enum WireError {
    BadFlit,
    LinkDown,
    LinkBusy,
    WrongTarget,
    DuplicateSnoop,
    NoSnoopSlot,
    RxCreditExhausted,
    // Retained for error-log code stability (code 8): DVM
    // routes since the 5.3 flit slice, so no path emits it.
    UnsupportedDvm,
    UnexpectedLcrdReturn,
    UnexpectedRxRsp,
    UnexpectedRxDat,
    UnknownSnoopResp,
    TxQueueFull,
    UnknownTxn,
    DuplicateTxn,
    NoTxnSlot,
    UnsupportedOp,
    DuplicateBeat,
    DuplicateResp,
    ProtocolError,
    WrongSource,
    DuplicateDvm,
    NoDvmSlot,
    UnknownDvmResp,
    LinkDeactivating,
}

/// One part of a DVM snoop presented to the PL2 DVM seam
/// (spec 5.3; mirrors `pl2_cache::ExtDvmReq`). Both parts
/// carry the same `dvm_id`/`op`/`tid`/`addr`; the DUT joins
/// them before the selected participant starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct WireDvmReq {
    pub dvm_id: u16,
    pub op: u8,
    pub part: u8,
    pub tid: usize,
    pub addr: u64,
}

pub const WIRE_DVM_REQ_EMPTY: WireDvmReq = WireDvmReq {
    dvm_id: 0,
    op: 0,
    part: 0,
    tid: 0,
    addr: 0,
};

/// DVM completion presented back for TX encode (mirrors
/// `pl2_cache::ExtDvmResp`): the participant has finished,
/// so the adapter queues the SnpResp Resp=I completion.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct WireDvmResp {
    pub dvm_id: u16,
    pub op: u8,
}

pub const WIRE_DVM_RESP_EMPTY: WireDvmResp = WireDvmResp { dvm_id: 0, op: 0 };

/// Decoded RXSNP presented to the PL2 external-snoop seam.
/// A DVM part sets `dvm_valid` and carries its payload in
/// `dvm` (with `snoop_id == dvm.dvm_id` and
/// `line_addr == dvm.addr`); `op` then holds the inert
/// `SnoopOp::Query` placeholder and the snoop control fields
/// are false, so the caller routes on `dvm_valid` first and
/// the snoop path is otherwise unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct WireSnoopReq {
    pub space: u8,
    pub line_addr: u64,
    pub snoop_id: u16,
    pub op: SnoopOp,
    pub ret_to_src: bool,
    pub prefer_unique_grant: bool,
    pub do_not_go_to_sd: bool,
    pub dvm_valid: bool,
    pub dvm: WireDvmReq,
}

/// DUT completion presented back for TX encode. `final_state`
/// is the retained state the Resp field encodes (5.1: the
/// opcode alone cannot grant or report permission).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct WireSnoopResp {
    pub snoop_id: u16,
    pub data_valid: bool,
    pub line_data: [u8; 64],
    pub final_state: CohState,
    pub dirty_transfer: bool,
}

/// One PL2-originated outbound request presented for TXREQ
/// issue (5.1). `data` is the retained copyback payload for
/// the write forms and is ignored otherwise; for an
/// allocating read it is overwritten by the fill beats. For
/// an NC form `line_addr` is the exact transfer address,
/// `size` the exact byte count (a power of two within one
/// line; the PL2 NC scheduler partitions a wider exact span
/// into such transfers, 6.1), `data[0..size]` the write
/// payload in span order, and `order`/`mem_attr`/`excl` the
/// 6.1-6.3 attributes. Coherent forms are full-line
/// (`size` 64, line-aligned) and the engine derives their
/// attributes. `upgrade_id` is the PL2 CleanUnique seam
/// identity (nonzero only for a permission-upgrade issue,
/// echoed in the completion); `owner_id`/`owner_valid` is
/// the PL2 demand identity (MSHR/writeback/NC mem-id)
/// echoed in the completion for exactly-once correlation.
/// Both zero/false marks generic issue. `tgt_node`/
/// `tgt_valid` names the platform endpoint home of a mapped
/// NC transfer (6.1): the TXREQ target and return node, and
/// the expected completion source; clear routes to the
/// configured default home. Coherent forms never set it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct WireTxnReq {
    pub space: u8,
    pub op: ChiReqOp,
    pub line_addr: u64,
    pub data: [u8; 64],
    pub exp_comp_ack: bool,
    pub qos: u8,
    pub upgrade_id: u16,
    pub owner_id: u16,
    pub owner_valid: bool,
    pub size: u8,
    pub order: u8,
    pub mem_attr: u8,
    pub excl: bool,
    pub tgt_node: u16,
    pub tgt_valid: bool,
}

/// Exactly-once outbound completion (5.2): returned state and
/// dirty transfer decide final permission, `line_data` is the
/// assembled fill for an allocating read, and `resp_err`
/// carries the platform verdict (EXOK distinct from error).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct WireTxnDone {
    pub space: u8,
    pub txn_id: u16,
    pub upgrade_id: u16,
    pub owner_id: u16,
    pub owner_valid: bool,
    pub op: ChiReqOp,
    pub line_addr: u64,
    pub size: u8,
    pub state: CohState,
    pub dirty_transfer: bool,
    pub resp_err: RespErr,
    pub data_valid: bool,
    pub line_data: [u8; 64],
    pub dbid_valid: bool,
    pub dbid: u16,
    pub read_receipt: bool,
}

/// Critical-data bypass event (spec 3.4): one partial fill
/// return whose completion form has arrived, so the returned
/// permission and the error verdict for the beats in
/// `beat_mask` are final, while the remaining beat and the
/// exactly-once `WireTxnDone` are still owed. `line_data`
/// carries the received beats at their line offsets; bytes
/// outside `beat_mask` are not valid. Queued only for an
/// owner-correlated allocating read (`ReadClean`/
/// `ReadUnique`) with a non-Invalid state and no error, and
/// only while the line is still incomplete: a return that
/// completes the transaction is covered by the completion
/// alone. A later beat carrying an error faults the
/// unresolved remainder and suppresses installation; it
/// cannot retract a sector already delivered from a good
/// beat (spec 3.9: the fault reaches each affected
/// unresolved demand).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct WireCritBeat {
    pub space: u8,
    pub owner_id: u16,
    pub op: ChiReqOp,
    pub line_addr: u64,
    pub beat_mask: u8,
    pub state: CohState,
    pub dirty_transfer: bool,
    pub line_data: [u8; 64],
}

pub const WIRE_CRIT_BEAT_EMPTY: WireCritBeat = WireCritBeat {
    space: 0,
    owner_id: 0,
    op: ChiReqOp::ReadClean,
    line_addr: 0,
    beat_mask: 0,
    state: CohState::Invalid,
    dirty_transfer: false,
    line_data: [0; 64],
};

pub const WIRE_TXN_REQ_EMPTY: WireTxnReq = WireTxnReq {
    space: 0,
    op: ChiReqOp::ReadClean,
    line_addr: 0,
    data: [0; 64],
    exp_comp_ack: false,
    qos: 0,
    upgrade_id: 0,
    owner_id: 0,
    owner_valid: false,
    size: 64,
    order: CHI_ORDER_NONE,
    mem_attr: 0,
    excl: false,
    tgt_node: 0,
    tgt_valid: false,
};

pub const WIRE_TXN_DONE_EMPTY: WireTxnDone = WireTxnDone {
    space: 0,
    txn_id: 0,
    upgrade_id: 0,
    owner_id: 0,
    owner_valid: false,
    op: ChiReqOp::ReadClean,
    line_addr: 0,
    size: 64,
    state: CohState::Invalid,
    dirty_transfer: false,
    resp_err: RespErr::Ok,
    data_valid: false,
    line_data: [0; 64],
    dbid_valid: false,
    dbid: 0,
    read_receipt: false,
};

const RSP_FLIT_EMPTY: RspFlit = RspFlit {
    qos: 0,
    tgt_node: 0,
    src_node: 0,
    txn_id: 0,
    op: ChiRspOp::RespLCrdReturn,
    resp: 0,
    resp_err: RespErr::Ok,
    dbid: 0,
    pcrd_type: 0,
};
const DAT_FLIT_EMPTY: DatFlit = DatFlit {
    qos: 0,
    tgt_node: 0,
    src_node: 0,
    txn_id: 0,
    op: ChiDatOp::DataLCrdReturn,
    resp: 0,
    resp_err: RespErr::Ok,
    dbid: 0,
    data_id: 0,
    be: 0,
    data: [0; 4],
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct WireSlot {
    valid: bool,
    snoop_id: u16,
    src_node: u16,
    snoop_txn: u16,
    qos: u8,
    op: SnoopOp,
    ret_to_src: bool,
    fwd_valid: bool,
    fwd_node: u16,
    fwd_txn: u16,
    do_not_go_to_sd: bool,
}
const WIRE_SLOT_EMPTY: WireSlot = WireSlot {
    valid: false,
    snoop_id: 0,
    src_node: 0,
    snoop_txn: 0,
    qos: 0,
    op: SnoopOp::Query,
    ret_to_src: false,
    fwd_valid: false,
    fwd_node: 0,
    fwd_txn: 0,
    do_not_go_to_sd: false,
};

/// One live DVM identity (5.3): wire identity, allocated
/// `dvm_id`, the payload both parts must agree on, and which
/// parts have arrived. Retained until the completion encodes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct WireDvmSlot {
    valid: bool,
    dvm_id: u16,
    src_node: u16,
    snoop_txn: u16,
    qos: u8,
    op: u8,
    tid: usize,
    addr: u64,
    part0: bool,
    part1: bool,
}
const WIRE_DVM_SLOT_EMPTY: WireDvmSlot = WireDvmSlot {
    valid: false,
    dvm_id: 0,
    src_node: 0,
    snoop_txn: 0,
    qos: 0,
    op: 0,
    tid: 0,
    addr: 0,
    part0: false,
    part1: false,
};

const REQ_FLIT_EMPTY: ReqFlit = ReqFlit {
    ns: false,
    qos: 0,
    tgt_node: 0,
    src_node: 0,
    txn_id: 0,
    return_node: 0,
    return_txn: 0,
    opcode: 0,
    addr: 0,
    size: 0,
    order: CHI_ORDER_NONE,
    mem_attr: 0,
    allow_retry: false,
    pcrd_type: 0,
    exp_comp_ack: false,
    excl: false,
};

/// TXREQ queue entry kind: initial issue, protocol-credit
/// retry, or protocol-credit return. Sending an issue/retry
/// entry marks the transaction state the peer can answer.
const TX_REQ_ISSUE: u8 = 0;
const TX_REQ_RETRY: u8 = 1;
const TX_REQ_PCRD_RETURN: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct TxReqEntry {
    flit: ReqFlit,
    txn_id: u16,
    kind: u8,
}
const TX_REQ_ENTRY_EMPTY: TxReqEntry = TxReqEntry {
    flit: REQ_FLIT_EMPTY,
    txn_id: 0,
    kind: TX_REQ_ISSUE,
};

/// One live outbound transaction (5.2 identity map): owner
/// operation and line, completion/data/DBID obligations,
/// protocol-credit state and exactly-once delivery state.
/// `line_data` is the retained copyback payload before the
/// DBID data phase and the assembled fill afterwards.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
struct WireTxnSlot {
    space: u8,
    valid: bool,
    txn_id: u16,
    upgrade_id: u16,
    owner_id: u16,
    owner_valid: bool,
    op: ChiReqOp,
    line_addr: u64,
    size: u8,
    order: u8,
    mem_attr: u8,
    excl: bool,
    tgt_node: u16,
    tgt_valid: bool,
    qos: u8,
    exp_comp_ack: bool,
    issued: bool,
    retried: bool,
    retry_queued: bool,
    state_valid: bool,
    state: CohState,
    dirty_transfer: bool,
    resp_err: RespErr,
    comp_received: bool,
    data_mask: u8,
    crit_queued_mask: u8,
    line_data: [u8; 64],
    dbid_valid: bool,
    dbid: u16,
    dbid_src: u16,
    ack_dbid_valid: bool,
    ack_dbid: u16,
    comp_src: u16,
    receipt: bool,
    retry_ack: bool,
    pcrd_type_valid: bool,
    pcrd_type: u8,
    pcrd_granted: bool,
    retry_pending: bool,
    pcrd_return_pending: bool,
    data_pending: bool,
    data_queued: bool,
    comp_ack_pending: bool,
    comp_ack_queued: bool,
    done_queued: bool,
    done_popped: bool,
}
const WIRE_TXN_SLOT_EMPTY: WireTxnSlot = WireTxnSlot {
    space: 0,
    valid: false,
    txn_id: 0,
    upgrade_id: 0,
    owner_id: 0,
    owner_valid: false,
    op: ChiReqOp::ReadClean,
    line_addr: 0,
    size: 64,
    order: CHI_ORDER_NONE,
    mem_attr: 0,
    excl: false,
    tgt_node: 0,
    tgt_valid: false,
    qos: 0,
    exp_comp_ack: false,
    issued: false,
    retried: false,
    retry_queued: false,
    state_valid: false,
    state: CohState::Invalid,
    dirty_transfer: false,
    resp_err: RespErr::Ok,
    comp_received: false,
    data_mask: 0,
    crit_queued_mask: 0,
    line_data: [0; 64],
    dbid_valid: false,
    dbid: 0,
    dbid_src: 0,
    ack_dbid_valid: false,
    ack_dbid: 0,
    comp_src: 0,
    receipt: false,
    retry_ack: false,
    pcrd_type_valid: false,
    pcrd_type: 0,
    pcrd_granted: false,
    retry_pending: false,
    pcrd_return_pending: false,
    data_pending: false,
    data_queued: false,
    comp_ack_pending: false,
    comp_ack_queued: false,
    done_queued: false,
    done_popped: false,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct ChiSnoopWire {
    local_node: u16,
    home_node: u16,
    widths: ChiLinkWidths,
    link_state: LinkState,
    bank: LinkCreditBank,
    slots: [WireSlot; WIRE_SNOOP_SLOTS],
    dvm_slots: [WireDvmSlot; WIRE_DVM_SLOTS],
    next_id: u16,
    txns: [WireTxnSlot; WIRE_TXN_SLOTS],
    next_txn_id: u16,
    tx_req: [TxReqEntry; WIRE_TX_REQ_DEPTH],
    tx_req_head: usize,
    tx_req_len: usize,
    done_q: [WireTxnDone; WIRE_DONE_DEPTH],
    done_head: usize,
    done_len: usize,
    crit_q: [WireCritBeat; WIRE_CRIT_DEPTH],
    crit_head: usize,
    crit_len: usize,
    tx_rsp: [RspFlit; WIRE_TX_RSP_DEPTH],
    tx_rsp_head: usize,
    tx_rsp_len: usize,
    tx_dat: [DatFlit; WIRE_TX_DAT_DEPTH],
    tx_dat_head: usize,
    tx_dat_len: usize,
    rx_snp_returns_owed: u8,
    rx_rsp_returns_owed: u8,
    rx_dat_returns_owed: u8,
    pub proto_errors: u64,
    pub rx_snp_accepted: u64,
    pub tx_rsp_sent: u64,
    pub tx_dat_sent: u64,
    /// DVM refusals: malformed, duplicate, mismatched or
    /// over-bound parts and unknown/mismatched completions.
    pub dvm_refused: u64,
    pub dvm_accepted: u64,
    pub dvm_completed: u64,
    pub data_suppressed: u64,
    pub sd_suppression_owed: u64,
    /// SnpPreferUnique encoded outcome forms (final Invalid
    /// vs retained Shared; PL2 holds the exact action count).
    pub prefer_unique_unique_action: u64,
    pub prefer_unique_shared_action: u64,
    pub tx_req_issued: u64,
    pub tx_req_sent: u64,
    pub rx_rsp_accepted: u64,
    pub rx_dat_accepted: u64,
    pub txn_completed: u64,
    /// Critical-beat events queued / dropped on a full
    /// bypass queue (the fill then settles at completion).
    pub crit_queued: u64,
    pub crit_dropped: u64,
    pub retries_queued: u64,
    pub pcrd_returns_queued: u64,
    pub comp_acks_queued: u64,
    pub link_activations: u64,
    pub link_deactivate_requests: u64,
    pub link_deactivations_completed: u64,
    pub link_activate_refused: u64,
    pub link_deactivate_refused: u64,
    pub deactivating_refused: u64,
}

#[ratchet::cl_pure]
impl ChiSnoopWire {
    pub const DEFAULT: Self = ChiSnoopWire {
        local_node: WIRE_DEFAULT_NODE,
        home_node: WIRE_DEFAULT_HOME,
        widths: ChiLinkWidths::PRODUCTION,
        link_state: LinkState::Down,
        bank: LinkCreditBank {
            tx: [WIRE_DEFAULT_CAP; 3],
            rx: [WIRE_DEFAULT_CAP; 3],
            cap: WIRE_DEFAULT_CAP,
        },
        slots: [WIRE_SLOT_EMPTY; WIRE_SNOOP_SLOTS],
        dvm_slots: [WIRE_DVM_SLOT_EMPTY; WIRE_DVM_SLOTS],
        next_id: 1,
        txns: [WIRE_TXN_SLOT_EMPTY; WIRE_TXN_SLOTS],
        next_txn_id: 0,
        tx_req: [TX_REQ_ENTRY_EMPTY; WIRE_TX_REQ_DEPTH],
        tx_req_head: 0,
        tx_req_len: 0,
        done_q: [WIRE_TXN_DONE_EMPTY; WIRE_DONE_DEPTH],
        done_head: 0,
        done_len: 0,
        crit_q: [WIRE_CRIT_BEAT_EMPTY; WIRE_CRIT_DEPTH],
        crit_head: 0,
        crit_len: 0,
        tx_rsp: [RSP_FLIT_EMPTY; WIRE_TX_RSP_DEPTH],
        tx_rsp_head: 0,
        tx_rsp_len: 0,
        tx_dat: [DAT_FLIT_EMPTY; WIRE_TX_DAT_DEPTH],
        tx_dat_head: 0,
        tx_dat_len: 0,
        rx_snp_returns_owed: 0,
        rx_rsp_returns_owed: 0,
        rx_dat_returns_owed: 0,
        proto_errors: 0,
        rx_snp_accepted: 0,
        tx_rsp_sent: 0,
        tx_dat_sent: 0,
        dvm_refused: 0,
        dvm_accepted: 0,
        dvm_completed: 0,
        data_suppressed: 0,
        sd_suppression_owed: 0,
        prefer_unique_unique_action: 0,
        prefer_unique_shared_action: 0,
        tx_req_issued: 0,
        tx_req_sent: 0,
        rx_rsp_accepted: 0,
        rx_dat_accepted: 0,
        txn_completed: 0,
        crit_queued: 0,
        crit_dropped: 0,
        retries_queued: 0,
        pcrd_returns_queued: 0,
        comp_acks_queued: 0,
        link_activations: 0,
        link_deactivate_requests: 0,
        link_deactivations_completed: 0,
        link_activate_refused: 0,
        link_deactivate_refused: 0,
        deactivating_refused: 0,
    };

    /// True while the link is not `Down` (`Active` or still
    /// draining in `Deactivating`); use `link_state` to tell
    /// accepting from draining.
    pub fn link_up(self) -> bool {
        self.link_state != LinkState::Down
    }
    pub fn link_state(self) -> LinkState {
        self.link_state
    }
    /// Owed RX credit-return pulses not yet flushed to the
    /// platform, all channels; deactivation completes only
    /// once this reaches zero.
    pub fn credit_returns_owed(self) -> u8 {
        self.rx_snp_returns_owed
            .saturating_add(self.rx_rsp_returns_owed)
            .saturating_add(self.rx_dat_returns_owed)
    }

    /// Drain predicate for deactivation completion (5.1/6.4):
    /// no live snoop, DVM or transaction identity, no queued TX
    /// or done work, no owed credit return.
    fn deactivation_drained(self) -> bool {
        pure::ChiSnoopWire::live_snoops(self) == 0
            && pure::ChiSnoopWire::live_dvms(self) == 0
            && pure::ChiSnoopWire::live_txns(self) == 0
            && self.tx_req_len == 0
            && self.tx_rsp_len == 0
            && self.tx_dat_len == 0
            && self.done_len == 0
            && self.crit_len == 0
            && self.rx_snp_returns_owed == 0
            && self.rx_rsp_returns_owed == 0
            && self.rx_dat_returns_owed == 0
    }

    /// `Deactivating -> Down` once drained; counts the one
    /// completed deactivation. Called after every step that
    /// can drain accepted work or flush owed credit returns.
    fn maybe_complete_deactivation_step(self) -> Self {
        let mut w = self;
        if w.link_state == LinkState::Deactivating && pure::ChiSnoopWire::deactivation_drained(w) {
            w.link_state = LinkState::Down;
            w.link_deactivations_completed += 1;
        }
        w
    }
    pub fn local_node(self) -> u16 {
        self.local_node
    }
    pub fn live_snoops(self) -> usize {
        let mut n = 0usize;
        let mut i = 0usize;
        while i < WIRE_SNOOP_SLOTS {
            if self.slots[i].valid {
                n += 1;
            }
            i += 1;
        }
        n
    }
    pub fn owns_snoop(self, snoop_id: u16) -> bool {
        let mut i = 0usize;
        while i < WIRE_SNOOP_SLOTS {
            if self.slots[i].valid && self.slots[i].snoop_id == snoop_id {
                return true;
            }
            i += 1;
        }
        false
    }
    pub fn live_dvms(self) -> usize {
        let mut n = 0usize;
        let mut i = 0usize;
        while i < WIRE_DVM_SLOTS {
            if self.dvm_slots[i].valid {
                n += 1;
            }
            i += 1;
        }
        n
    }
    pub fn owns_dvm(self, dvm_id: u16) -> bool {
        let mut i = 0usize;
        while i < WIRE_DVM_SLOTS {
            if self.dvm_slots[i].valid && self.dvm_slots[i].dvm_id == dvm_id {
                return true;
            }
            i += 1;
        }
        false
    }
    pub fn tx_rsp_pending(self) -> usize {
        self.tx_rsp_len
    }
    pub fn tx_dat_pending(self) -> usize {
        self.tx_dat_len
    }
    pub fn tx_credit(self, ch: TxChannel) -> u8 {
        self.bank.tx[ch as usize]
    }
    pub fn rx_snp_credit(self) -> u8 {
        self.bank.rx[RxChannel::Snp as usize]
    }

    /// Generalised RX credit return: the slot/storage for the
    /// arrival is secured (or the flit refused), so one granted
    /// credit returns to the peer as an owed LCRDV pulse.
    fn rx_credit_return_step(self, ch: RxChannel) -> Self {
        let mut w = self;
        let slot = ch as usize;
        if w.bank.rx[slot] < w.bank.cap {
            w.bank.rx[slot] += 1;
            match ch {
                RxChannel::Rsp => w.rx_rsp_returns_owed = w.rx_rsp_returns_owed.saturating_add(1),
                RxChannel::Dat => w.rx_dat_returns_owed = w.rx_dat_returns_owed.saturating_add(1),
                RxChannel::Snp => w.rx_snp_returns_owed = w.rx_snp_returns_owed.saturating_add(1),
            }
        }
        w
    }

    pub fn home_node(self) -> u16 {
        self.home_node
    }
    /// Bound platform widths every wire encode/decode uses.
    pub fn widths(self) -> ChiLinkWidths {
        self.widths
    }
    /// The installed platform binding: local/home node, the
    /// configured credit cap and the bound widths.
    pub fn binding(self) -> ChiPlatformBinding {
        ChiPlatformBinding {
            local_node: self.local_node,
            home_node: self.home_node,
            cap: self.bank.cap,
            widths: self.widths,
        }
    }
    pub fn live_txns(self) -> usize {
        let mut n = 0usize;
        let mut i = 0usize;
        while i < WIRE_TXN_SLOTS {
            if self.txns[i].valid {
                n += 1;
            }
            i += 1;
        }
        n
    }
    pub fn owns_txn(self, txn_id: u16) -> bool {
        pure::ChiSnoopWire::txn_index(self, txn_id) < WIRE_TXN_SLOTS
    }
    pub fn tx_req_pending(self) -> usize {
        self.tx_req_len
    }
    pub fn done_pending(self) -> usize {
        self.done_len
    }
    pub fn rx_rsp_credit(self) -> u8 {
        self.bank.rx[RxChannel::Rsp as usize]
    }
    pub fn rx_dat_credit(self) -> u8 {
        self.bank.rx[RxChannel::Dat as usize]
    }

    fn txn_index(self, txn_id: u16) -> usize {
        let mut i = 0usize;
        while i < WIRE_TXN_SLOTS {
            if self.txns[i].valid && self.txns[i].txn_id == txn_id {
                return i;
            }
            i += 1;
        }
        WIRE_TXN_SLOTS
    }

    fn op_expect_data(op: ChiReqOp) -> bool {
        op == ChiReqOp::ReadClean || op == ChiReqOp::ReadUnique || op == ChiReqOp::ReadNoSnp
    }
    fn op_is_nc(op: ChiReqOp) -> bool {
        op == ChiReqOp::ReadNoSnp || op == ChiReqOp::WriteNoSnpFull || op == ChiReqOp::WriteNoSnpPtl
    }
    /// DAT beats a read completion must assemble: both beats
    /// for a full line, only the beats the exact NC span
    /// touches otherwise (6.1: no widened transfer).
    fn req_beat_mask(op: ChiReqOp, addr: u64, size: u8) -> u8 {
        if !pure::ChiSnoopWire::op_is_nc(op) {
            return 0b11;
        }
        let off = (addr & 63) as usize;
        let end = off + size as usize;
        let mut mask = 0u8;
        if off < 32 {
            mask |= 0b01;
        }
        if end > 32 {
            mask |= 0b10;
        }
        mask
    }
    fn op_supported(op: ChiReqOp) -> bool {
        match op {
            ChiReqOp::ReadClean
            | ChiReqOp::ReadUnique
            | ChiReqOp::CleanUnique
            | ChiReqOp::MakeUnique
            | ChiReqOp::CleanShared
            | ChiReqOp::CleanInvalid
            | ChiReqOp::MakeInvalid
            | ChiReqOp::Evict
            | ChiReqOp::WriteCleanFull
            | ChiReqOp::WriteBackFull
            | ChiReqOp::ReadNoSnp
            | ChiReqOp::WriteNoSnpFull
            | ChiReqOp::WriteNoSnpPtl => true,
            ChiReqOp::PCrdReturn => false,
        }
    }

    /// REQ flit for a slot. Coherent forms are full-line
    /// (5.1): Allocate only on the allocating reads, every
    /// form Cacheable/EWA/SnpAttr, no order, 64-byte size.
    /// NC forms carry the exact address/size and the 6.1
    /// attributes the scheduler selected (SnpAttr/Cacheable/
    /// Allocate/EWA zero, Device per class, Endpoint Order
    /// for an ordered stream, exclusive form for LR/SC).
    /// `return_node`/`return_txn` name the completion target
    /// identity (home node, this transaction).
    fn req_flit_step(self, idx: usize, allow_retry: bool, pcrd_type: u8) -> ReqFlit {
        let slot = self.txns[idx];
        let nc = pure::ChiSnoopWire::op_is_nc(slot.op);
        let mut mem_attr = MEM_ATTR_CACHEABLE | MEM_ATTR_EWA | MEM_ATTR_SNP_ATTR;
        if slot.op == ChiReqOp::ReadClean || slot.op == ChiReqOp::ReadUnique {
            mem_attr |= MEM_ATTR_ALLOCATE;
        }
        if nc {
            mem_attr = slot.mem_attr;
        }
        // A mapped NC transfer homes at its endpoint node;
        // every other form at the configured default home.
        let home = if slot.tgt_valid {
            slot.tgt_node
        } else {
            self.home_node
        };
        ReqFlit {
            ns: slot.space != 0,
            qos: slot.qos,
            tgt_node: home,
            src_node: self.local_node,
            txn_id: slot.txn_id,
            return_node: home,
            return_txn: slot.txn_id,
            opcode: pure::ChiReqOp::opcode(slot.op),
            addr: slot.line_addr,
            size: if nc {
                match slot.size {
                    1 => 0,
                    2 => 1,
                    4 => 2,
                    8 => 3,
                    16 => 4,
                    32 => 5,
                    _ => 6,
                }
            } else {
                6
            },
            order: if nc { slot.order } else { CHI_ORDER_NONE },
            mem_attr,
            allow_retry,
            pcrd_type,
            exp_comp_ack: slot.exp_comp_ack,
            excl: nc && slot.excl,
        }
    }

    fn queue_tx_req_step(self, entry: TxReqEntry) -> Self {
        let mut w = self;
        let tail = (w.tx_req_head + w.tx_req_len) % WIRE_TX_REQ_DEPTH;
        w.tx_req[tail] = entry;
        w.tx_req_len += 1;
        w
    }

    /// Free a slot once its completion has popped and every
    /// queued obligation (CompAck, PCrdReturn, write data,
    /// retry) has secured TX queue storage. Queued-but-unsent
    /// CompAck/PCrdReturn flits carry their own identity and
    /// do not retain the slot.
    fn maybe_free_step(self, idx: usize) -> Self {
        let mut w = self;
        let slot = w.txns[idx];
        if slot.valid
            && slot.done_popped
            && !slot.comp_ack_pending
            && !slot.pcrd_return_pending
            && !slot.data_pending
            && !slot.retry_pending
        {
            w.txns[idx] = WIRE_TXN_SLOT_EMPTY;
        }
        w
    }

    /// Record a completion-form Resp/RespErr (and the DBID a
    /// CompAck must name) on a slot. The returned state is
    /// authoritative (5.1); a later form naming a different
    /// state or dirty transfer is a protocol error and the
    /// flit is refused with no state change. Returns false on
    /// refusal.
    fn record_resp_step(
        self,
        idx: usize,
        resp: u8,
        err: RespErr,
        dbid: u16,
        capture_ack_dbid: bool,
    ) -> (Self, bool) {
        let mut w = self;
        let (state, dirty) = match pure::decode_resp(resp) {
            Some(v) => v,
            None => return (w, false),
        };
        if w.txns[idx].state_valid
            && (w.txns[idx].state != state || w.txns[idx].dirty_transfer != dirty)
        {
            return (w, false);
        }
        w.txns[idx].state_valid = true;
        w.txns[idx].state = state;
        w.txns[idx].dirty_transfer = dirty;
        if w.txns[idx].resp_err == RespErr::Ok {
            w.txns[idx].resp_err = err;
        }
        if capture_ack_dbid {
            if !w.txns[idx].ack_dbid_valid {
                w.txns[idx].ack_dbid_valid = true;
                w.txns[idx].ack_dbid = dbid;
            } else if w.txns[idx].ack_dbid != dbid {
                // A second, different DBID for one completion:
                // counted, the first identity is retained.
                w.proto_errors += 1;
            }
        }
        (w, true)
    }

    fn txn_complete(self, idx: usize) -> bool {
        let slot = self.txns[idx];
        slot.comp_received
            && (!pure::ChiSnoopWire::op_expect_data(slot.op)
                || slot.data_mask
                    == pure::ChiSnoopWire::req_beat_mask(slot.op, slot.line_addr, slot.size))
            && (!pure::ChiReqOp::expects_dbid(slot.op) || slot.data_queued)
    }

    /// Queue the critical-data bypass event for a partial
    /// fill whose verdict is final (spec 3.4): completion
    /// form received (CompData beat, RespSepData, or the
    /// Comp owing after forwarded data), non-Invalid state,
    /// no error on any beat received so far, and the line
    /// still incomplete. DataSepResp beats ahead of their
    /// RespSepData queue nothing: permission and error are
    /// not final until the separate response lands, at
    /// which point this runs again from the RXRSP intake.
    /// One event per transaction (the first final partial
    /// mask); a full bypass queue drops the event counted
    /// and the demand settles at completion instead.
    fn maybe_queue_crit_step(self, idx: usize) -> Self {
        let mut w = self;
        let slot = w.txns[idx];
        if !slot.valid
            || !slot.owner_valid
            || (slot.op != ChiReqOp::ReadClean && slot.op != ChiReqOp::ReadUnique)
            || !slot.comp_received
            || !slot.state_valid
            || slot.state == CohState::Invalid
            || (slot.resp_err != RespErr::Ok && slot.resp_err != RespErr::ExOk)
            || slot.data_mask == 0
            || slot.data_mask == slot.crit_queued_mask
            || pure::ChiSnoopWire::txn_complete(w, idx)
        {
            return w;
        }
        w.txns[idx].crit_queued_mask = slot.data_mask;
        if w.crit_len >= WIRE_CRIT_DEPTH {
            w.crit_dropped += 1;
            return w;
        }
        let tail = (w.crit_head + w.crit_len) % WIRE_CRIT_DEPTH;
        w.crit_q[tail] = WireCritBeat {
            space: slot.space,
            owner_id: slot.owner_id,
            op: slot.op,
            line_addr: slot.line_addr,
            beat_mask: slot.data_mask,
            state: slot.state,
            dirty_transfer: slot.dirty_transfer,
            line_data: slot.line_data,
        };
        w.crit_len += 1;
        w.crit_queued += 1;
        w
    }

    /// Pop the oldest queued critical-beat event. The
    /// consumer holds it under backpressure; the event is
    /// an early-delivery hint with exactly-once effect at
    /// the waiter, never a second completion.
    pub fn pop_crit_step(self) -> (Self, Option<WireCritBeat>) {
        let mut w = self;
        if w.crit_len == 0 {
            return (w, None);
        }
        let crit = w.crit_q[w.crit_head];
        w.crit_head = (w.crit_head + 1) % WIRE_CRIT_DEPTH;
        w.crit_len -= 1;
        (w, Some(crit))
    }

    pub fn crit_pending(self) -> usize {
        self.crit_len
    }

    /// Queue the exactly-once completion once every obligation
    /// is discharged: completion form received, both data
    /// beats assembled for an allocating read, write data
    /// queued for a copyback. A required CompAck and a held
    /// protocol credit become pending TX flits; the slot is
    /// retained until they queue and the completion pops.
    fn finalize_step(self, idx: usize) -> Self {
        let mut w = self;
        if !w.txns[idx].valid
            || w.txns[idx].done_queued
            || !pure::ChiSnoopWire::txn_complete(w, idx)
        {
            return w;
        }
        let slot = w.txns[idx];
        // NC read data presents span-relative (`data[0]` is
        // the exact address byte), matching the legacy
        // response form the NC scheduler assembles from;
        // coherent fill data is the full line.
        let mut done_data = slot.line_data;
        if slot.op == ChiReqOp::ReadNoSnp {
            let off = (slot.line_addr & 63) as usize;
            let mut shifted = [0u8; 64];
            let mut i = 0usize;
            while i < slot.size as usize && off + i < 64 {
                shifted[i] = slot.line_data[off + i];
                i += 1;
            }
            done_data = shifted;
        }
        let tail = (w.done_head + w.done_len) % WIRE_DONE_DEPTH;
        w.done_q[tail] = WireTxnDone {
            space: slot.space,
            txn_id: slot.txn_id,
            upgrade_id: slot.upgrade_id,
            owner_id: slot.owner_id,
            owner_valid: slot.owner_valid,
            op: slot.op,
            line_addr: slot.line_addr,
            size: slot.size,
            state: slot.state,
            dirty_transfer: slot.dirty_transfer,
            resp_err: slot.resp_err,
            data_valid: pure::ChiSnoopWire::op_expect_data(slot.op),
            line_data: done_data,
            dbid_valid: slot.dbid_valid,
            dbid: slot.dbid,
            read_receipt: slot.receipt,
        };
        w.done_len += 1;
        w.txns[idx].done_queued = true;
        w.txn_completed += 1;
        if slot.exp_comp_ack && !slot.comp_ack_queued {
            w.txns[idx].comp_ack_pending = true;
        }
        if slot.pcrd_granted && !slot.retry_pending {
            // Grant raced completion with no retry to consume
            // it: return the credit (5.2).
            w.txns[idx].pcrd_granted = false;
            w.txns[idx].pcrd_return_pending = true;
        }
        w
    }

    /// Queue pending TX flits whose storage has freed: write
    /// data beats (TXDAT, two-beat all-or-nothing), CompAck
    /// (TXRSP), retry and PCrdReturn (TXREQ). Called after
    /// every intake, issue and TX pop; queueing never drops
    /// an obligation, it only waits for storage.
    fn pump_step(self) -> Self {
        let mut w = self;
        // Write data phase, gated on the DBID (5.2): payload
        // retained in the slot until its beats queue (both
        // beats for a copyback, only the beats the exact NC
        // span touches for a WriteNoSnp, with exact byte
        // enables so no byte outside the span is enabled).
        let mut i = 0usize;
        while i < WIRE_TXN_SLOTS {
            let slot0 = w.txns[i];
            let beat_mask =
                pure::ChiSnoopWire::req_beat_mask(slot0.op, slot0.line_addr, slot0.size);
            let n_beats = (beat_mask & 1) as usize + ((beat_mask >> 1) & 1) as usize;
            if slot0.valid && slot0.data_pending && w.tx_dat_len + n_beats <= WIRE_TX_DAT_DEPTH {
                let slot = slot0;
                let nc = pure::ChiSnoopWire::op_is_nc(slot.op);
                let resp_code = if slot.op == ChiReqOp::WriteBackFull {
                    pure::encode_resp(CohState::Invalid, true)
                } else if nc {
                    pure::encode_resp(CohState::Invalid, false)
                } else {
                    // WriteCleanFull retains a UniqueClean copy;
                    // the completion Resp confirms the state.
                    pure::encode_resp(CohState::UniqueClean, false)
                };
                let span_off = (slot.line_addr & 63) as usize;
                let mut beat = 0usize;
                while beat < 2 {
                    if beat_mask & (1u8 << beat) != 0 {
                        let mut data = [0u64; 4];
                        let mut be = 0u32;
                        let mut lane = 0usize;
                        while lane < 32 {
                            let line_off = beat * 32 + lane;
                            // Payload byte for this lane: the
                            // full line for a copyback, the
                            // span-relative byte for NC.
                            let (present, byte) = if nc {
                                if line_off >= span_off && line_off < span_off + slot.size as usize
                                {
                                    (true, slot.line_data[line_off - span_off])
                                } else {
                                    (false, 0)
                                }
                            } else {
                                (true, slot.line_data[line_off])
                            };
                            if present {
                                be |= 1u32 << lane;
                                data[lane / 8] |= (byte as u64).wrapping_shl((lane % 8) as u32 * 8);
                            }
                            lane += 1;
                        }
                        let data_id = match pure::beat_data_id(beat) {
                            Some(v) => v,
                            None => 0,
                        };
                        let tail = (w.tx_dat_head + w.tx_dat_len) % WIRE_TX_DAT_DEPTH;
                        w.tx_dat[tail] = DatFlit {
                            qos: slot.qos,
                            tgt_node: slot.dbid_src,
                            src_node: w.local_node,
                            txn_id: slot.dbid,
                            op: if nc {
                                ChiDatOp::NonCopyBackWrData
                            } else {
                                ChiDatOp::CopyBackWrData
                            },
                            resp: resp_code,
                            resp_err: RespErr::Ok,
                            dbid: slot.dbid,
                            data_id,
                            be,
                            data,
                        };
                        w.tx_dat_len += 1;
                    }
                    beat += 1;
                }
                w.txns[i].data_pending = false;
                w.txns[i].data_queued = true;
                w = pure::ChiSnoopWire::finalize_step(w, i);
                w = pure::ChiSnoopWire::maybe_free_step(w, i);
            }
            i += 1;
        }
        // CompAck, once, after the required responses (5.2).
        let mut i = 0usize;
        while i < WIRE_TXN_SLOTS {
            if w.txns[i].valid && w.txns[i].comp_ack_pending && w.tx_rsp_len < WIRE_TX_RSP_DEPTH {
                let slot = w.txns[i];
                let tail = (w.tx_rsp_head + w.tx_rsp_len) % WIRE_TX_RSP_DEPTH;
                w.tx_rsp[tail] = RspFlit {
                    qos: slot.qos,
                    tgt_node: slot.comp_src,
                    src_node: w.local_node,
                    txn_id: slot.ack_dbid,
                    op: ChiRspOp::CompAck,
                    resp: 0,
                    resp_err: RespErr::Ok,
                    dbid: slot.ack_dbid,
                    pcrd_type: 0,
                };
                w.tx_rsp_len += 1;
                w.txns[i].comp_ack_pending = false;
                w.txns[i].comp_ack_queued = true;
                w.comp_acks_queued += 1;
                w = pure::ChiSnoopWire::maybe_free_step(w, i);
            }
            i += 1;
        }
        // Retry (AllowRetry=0, granted credit type) and
        // PCrdReturn on the TXREQ queue.
        let mut i = 0usize;
        while i < WIRE_TXN_SLOTS {
            if w.txns[i].valid && w.txns[i].retry_pending && w.tx_req_len < WIRE_TX_REQ_DEPTH {
                let flit = pure::ChiSnoopWire::req_flit_step(w, i, false, w.txns[i].pcrd_type);
                let entry = TxReqEntry {
                    flit,
                    txn_id: w.txns[i].txn_id,
                    kind: TX_REQ_RETRY,
                };
                w = pure::ChiSnoopWire::queue_tx_req_step(w, entry);
                w.txns[i].retry_pending = false;
                w.txns[i].retry_ack = false;
                w.txns[i].pcrd_granted = false;
                w.txns[i].retried = true;
                w.txns[i].retry_queued = true;
                w.retries_queued += 1;
            }
            if w.txns[i].valid && w.txns[i].pcrd_return_pending && w.tx_req_len < WIRE_TX_REQ_DEPTH
            {
                let slot = w.txns[i];
                let home = if slot.tgt_valid {
                    slot.tgt_node
                } else {
                    w.home_node
                };
                let entry = TxReqEntry {
                    flit: ReqFlit {
                        ns: false,
                        qos: slot.qos,
                        tgt_node: home,
                        src_node: w.local_node,
                        txn_id: slot.txn_id,
                        return_node: home,
                        return_txn: slot.txn_id,
                        opcode: pure::ChiReqOp::opcode(ChiReqOp::PCrdReturn),
                        addr: slot.line_addr,
                        size: 6,
                        order: CHI_ORDER_NONE,
                        mem_attr: 0,
                        allow_retry: false,
                        pcrd_type: slot.pcrd_type,
                        exp_comp_ack: false,
                        excl: false,
                    },
                    txn_id: slot.txn_id,
                    kind: TX_REQ_PCRD_RETURN,
                };
                w = pure::ChiSnoopWire::queue_tx_req_step(w, entry);
                w.txns[i].pcrd_return_pending = false;
                w.pcrd_returns_queued += 1;
                w = pure::ChiSnoopWire::maybe_free_step(w, i);
            }
            i += 1;
        }
        w
    }

    /// Issue one PL2-originated request (5.1/5.2): allocate a
    /// unique TxnID and slot, secure TXREQ queue storage, and
    /// queue the flit. Backpressure (`LinkDown`, `NoTxnSlot`,
    /// `TxQueueFull`, `DuplicateTxn` for a live same-line
    /// transaction, which CHI hazard rules serialize) holds
    /// the request at the caller; nothing is dropped and no
    /// identity is consumed on refusal. A malformed shape
    /// (unaligned coherent line, NC size not a power of two
    /// within one line, WriteNoSnpFull not a full line,
    /// NC attributes outside 6.1, exclusive on a coherent
    /// form) is `BadFlit`: the caller faults the owner
    /// before any side effect (6.1).
    pub fn issue_txn_step(self, req: WireTxnReq) -> (Self, Result<u16, WireError>) {
        let mut w = self;
        if !pure::ChiSnoopWire::op_supported(req.op) {
            return (w, Err(WireError::UnsupportedOp));
        }
        if w.link_state == LinkState::Down {
            return (w, Err(WireError::LinkDown));
        }
        if w.link_state == LinkState::Deactivating {
            // Warm shutdown (6.4): no new offers; the caller
            // holds the request as backpressure, counted.
            w.deactivating_refused += 1;
            return (w, Err(WireError::LinkDeactivating));
        }
        let nc = pure::ChiSnoopWire::op_is_nc(req.op);
        let shape_ok = if nc {
            (req.size != 0 && req.size & (req.size - 1) == 0)
                && req.size <= 64
                && (req.line_addr & 63) as usize + req.size as usize <= 64
                && req.order <= 0b11
                && req.mem_attr & !MEM_ATTR_DEVICE == 0
                && (req.op != ChiReqOp::WriteNoSnpFull
                    || (req.size == 64 && req.line_addr & 63 == 0))
                && (req.op != ChiReqOp::WriteNoSnpPtl || req.size < 64)
        } else {
            req.line_addr & 63 == 0 && req.size == 64 && !req.excl
        };
        // An endpoint target is an NC-only platform binding
        // inside the bound node width, and the address inside
        // the bound PA width; a coherent form carrying an
        // endpoint target, or either field outside its bound
        // width, is a malformed shape, never truncated.
        if !shape_ok
            || req.space > 1
            || !pure::ChiLinkWidths::fits_pa(w.widths, req.line_addr)
            || (req.tgt_valid && (!nc || !pure::ChiLinkWidths::fits_node(w.widths, req.tgt_node)))
        {
            return (w, Err(WireError::BadFlit));
        }
        w = pure::ChiSnoopWire::pump_step(w);
        let mut slot_idx = WIRE_TXN_SLOTS;
        let mut i = 0usize;
        while i < WIRE_TXN_SLOTS {
            if w.txns[i].valid
                && w.txns[i].space == req.space
                && (w.txns[i].line_addr & !63) == (req.line_addr & !63)
            {
                return (w, Err(WireError::DuplicateTxn));
            }
            if !w.txns[i].valid && slot_idx == WIRE_TXN_SLOTS {
                slot_idx = i;
            }
            i += 1;
        }
        if slot_idx == WIRE_TXN_SLOTS {
            return (w, Err(WireError::NoTxnSlot));
        }
        if w.tx_req_len >= WIRE_TX_REQ_DEPTH {
            return (w, Err(WireError::TxQueueFull));
        }
        // Allocate under the bound TxnID width, never a live
        // identity. The search is bounded by the bound ID
        // space, so an exhausted identity space backpressures
        // as `NoTxnSlot` instead of aliasing or spinning.
        let id_mask = pure::ChiLinkWidths::txn_mask(w.widths) as u16;
        let mut id = w.next_txn_id & id_mask;
        let mut attempts = 0u32;
        while pure::ChiSnoopWire::owns_txn(w, id) {
            attempts += 1;
            if attempts > id_mask as u32 {
                return (w, Err(WireError::NoTxnSlot));
            }
            id = id.wrapping_add(1) & id_mask;
        }
        w.next_txn_id = id.wrapping_add(1) & id_mask;
        w.txns[slot_idx] = WireTxnSlot {
            space: req.space,
            valid: true,
            txn_id: id,
            upgrade_id: req.upgrade_id,
            owner_id: req.owner_id,
            owner_valid: req.owner_valid,
            op: req.op,
            line_addr: req.line_addr,
            size: req.size,
            order: req.order,
            mem_attr: req.mem_attr,
            excl: req.excl,
            tgt_node: req.tgt_node,
            tgt_valid: req.tgt_valid,
            qos: req.qos,
            exp_comp_ack: req.exp_comp_ack,
            issued: false,
            retried: false,
            retry_queued: false,
            state_valid: false,
            state: CohState::Invalid,
            dirty_transfer: false,
            resp_err: RespErr::Ok,
            comp_received: false,
            data_mask: 0,
            crit_queued_mask: 0,
            line_data: req.data,
            dbid_valid: false,
            dbid: 0,
            dbid_src: 0,
            ack_dbid_valid: false,
            ack_dbid: 0,
            comp_src: if req.tgt_valid {
                req.tgt_node
            } else {
                w.home_node
            },
            receipt: false,
            retry_ack: false,
            pcrd_type_valid: false,
            pcrd_type: 0,
            pcrd_granted: false,
            retry_pending: false,
            pcrd_return_pending: false,
            data_pending: false,
            data_queued: false,
            comp_ack_pending: false,
            comp_ack_queued: false,
            done_queued: false,
            done_popped: false,
        };
        let flit = pure::ChiSnoopWire::req_flit_step(w, slot_idx, true, 0);
        let entry = TxReqEntry {
            flit,
            txn_id: id,
            kind: TX_REQ_ISSUE,
        };
        w = pure::ChiSnoopWire::queue_tx_req_step(w, entry);
        w.tx_req_issued += 1;
        (w, Ok(id))
    }

    /// Send one queued TXREQ flit if the link is not down
    /// (queued issue/retry/PCrdReturn drains through
    /// `Deactivating`) and a TXREQ credit is available;
    /// otherwise hold it queued. Sending marks the
    /// transaction issued (responses are protocol errors
    /// before this point).
    pub fn pop_tx_req_step(self) -> (Self, Option<[u64; 2]>) {
        let mut w = pure::ChiSnoopWire::pump_step(self);
        while w.link_state != LinkState::Down && w.tx_req_len > 0 {
            let slot = TxChannel::Req as usize;
            if w.bank.tx[slot] == 0 {
                return (
                    pure::ChiSnoopWire::maybe_complete_deactivation_step(w),
                    None,
                );
            }
            w.bank.tx[slot] -= 1;
            let entry = w.tx_req[w.tx_req_head];
            w.tx_req_head = (w.tx_req_head + 1) % WIRE_TX_REQ_DEPTH;
            w.tx_req_len -= 1;
            let idx = pure::ChiSnoopWire::txn_index(w, entry.txn_id);
            if idx < WIRE_TXN_SLOTS {
                if entry.kind == TX_REQ_ISSUE {
                    w.txns[idx].issued = true;
                } else if entry.kind == TX_REQ_RETRY {
                    w.txns[idx].retry_queued = false;
                }
            }
            match pure::ReqFlit::encode_with(entry.flit, w.widths) {
                Ok(words) => {
                    w.tx_req_sent += 1;
                    w = pure::ChiSnoopWire::pump_step(w);
                    return (
                        pure::ChiSnoopWire::maybe_complete_deactivation_step(w),
                        Some(words),
                    );
                }
                Err(_) => w.proto_errors += 1,
            }
        }
        (
            pure::ChiSnoopWire::maybe_complete_deactivation_step(w),
            None,
        )
    }

    /// Peer TXREQ credit return (LCRDV pulse count; there is
    /// no RXREQ channel to carry an LCrdReturn flit for this
    /// direction). Surplus grants clamp at the cap.
    pub fn grant_tx_req_credit_step(self, n: u8) -> Self {
        let mut w = self;
        let slot = TxChannel::Req as usize;
        let mut i = 0u8;
        while i < n {
            if w.bank.tx[slot] < w.bank.cap {
                w.bank.tx[slot] += 1;
            }
            i = i.wrapping_add(1);
        }
        w
    }

    /// Pop one exactly-once completion, freeing its slot once
    /// every queued obligation has storage. Consumer
    /// backpressure is transaction-slot backpressure at issue.
    pub fn pop_completion_step(self) -> (Self, Option<WireTxnDone>) {
        let mut w = self;
        if w.done_len == 0 {
            return (w, None);
        }
        let done = w.done_q[w.done_head];
        w.done_head = (w.done_head + 1) % WIRE_DONE_DEPTH;
        w.done_len -= 1;
        let idx = pure::ChiSnoopWire::txn_index(w, done.txn_id);
        if idx < WIRE_TXN_SLOTS {
            w.txns[idx].done_popped = true;
            w = pure::ChiSnoopWire::maybe_free_step(w, idx);
        }
        (
            pure::ChiSnoopWire::maybe_complete_deactivation_step(w),
            Some(done),
        )
    }

    /// Take the oldest queued completion whose routing stash
    /// is free (completion bypass): a held returned-state
    /// report (full PL2 absent-line join buffer) must not
    /// stall demand/grant completions behind it, since a
    /// demand install is what frees a join entry. Routing
    /// class is owner demand, else permission grant, else
    /// returned-state report (a failed or Invalid generic
    /// completion needs no stash). Same-line order is
    /// preserved: a candidate never overtakes an earlier
    /// queued completion for its line, nor a held stash
    /// entry for its line (`held_valid`/`held_line`, grant,
    /// update, demand order). Exactly once, as
    /// `pop_completion_step`.
    pub fn take_completion_step(
        self,
        grant_free: bool,
        update_free: bool,
        done_free: bool,
        held_valid: [bool; 3],
        held_line: [u64; 3],
    ) -> (Self, Option<WireTxnDone>) {
        let mut w = self;
        let mut i = 0usize;
        while i < w.done_len {
            let cand = w.done_q[(w.done_head + i) % WIRE_DONE_DEPTH];
            let failed = cand.resp_err == RespErr::DataError
                || cand.resp_err == RespErr::NonDataError;
            let mut routable = if cand.owner_valid {
                done_free
            } else if cand.upgrade_id != 0 {
                grant_free
            } else if cand.state != CohState::Invalid && !failed {
                update_free
            } else {
                true
            };
            let mut k = 0usize;
            while k < 3 {
                if held_valid[k] && held_line[k] == cand.line_addr {
                    routable = false;
                }
                k += 1;
            }
            let mut j = 0usize;
            while j < i {
                if w.done_q[(w.done_head + j) % WIRE_DONE_DEPTH].line_addr == cand.line_addr {
                    routable = false;
                }
                j += 1;
            }
            if routable {
                let mut m = i;
                while m + 1 < w.done_len {
                    let dst = (w.done_head + m) % WIRE_DONE_DEPTH;
                    let src = (w.done_head + m + 1) % WIRE_DONE_DEPTH;
                    w.done_q[dst] = w.done_q[src];
                    m += 1;
                }
                w.done_len -= 1;
                let idx = pure::ChiSnoopWire::txn_index(w, cand.txn_id);
                if idx < WIRE_TXN_SLOTS {
                    w.txns[idx].done_popped = true;
                    w = pure::ChiSnoopWire::maybe_free_step(w, idx);
                }
                return (
                    pure::ChiSnoopWire::maybe_complete_deactivation_step(w),
                    Some(cand),
                );
            }
            i += 1;
        }
        (w, None)
    }

    pub fn take_rx_rsp_credit_returns_step(self) -> (Self, u8) {
        let mut w = self;
        let n = w.rx_rsp_returns_owed;
        w.rx_rsp_returns_owed = 0;
        (pure::ChiSnoopWire::maybe_complete_deactivation_step(w), n)
    }
    pub fn take_rx_dat_credit_returns_step(self) -> (Self, u8) {
        let mut w = self;
        let n = w.rx_dat_returns_owed;
        w.rx_dat_returns_owed = 0;
        (pure::ChiSnoopWire::maybe_complete_deactivation_step(w), n)
    }

    /// Platform binding (1.5/7.2): install local/home/cap/
    /// widths atomically, only while the link is down and
    /// idle, so a rebind cannot strand live identities or
    /// manufacture credits. A busy link refuses `LinkBusy`
    /// and an invalid binding `BadFlit`, both with the
    /// installed binding and all wire state unchanged. On
    /// install the credit bank resets to the bound cap, owed
    /// RX credit returns clear, and the TxnID allocator
    /// cursor masks into the bound TxnID width.
    pub fn configure_binding_step(
        self,
        binding: ChiPlatformBinding,
    ) -> (Self, Result<(), WireError>) {
        let mut w = self;
        if w.link_state != LinkState::Down
            || pure::ChiSnoopWire::live_snoops(w) > 0
            || pure::ChiSnoopWire::live_dvms(w) > 0
            || pure::ChiSnoopWire::live_txns(w) > 0
            || w.tx_req_len > 0
            || w.done_len > 0
            || w.crit_len > 0
            || w.tx_rsp_len > 0
            || w.tx_dat_len > 0
            || pure::ChiSnoopWire::credit_returns_owed(w) > 0
        {
            return (w, Err(WireError::LinkBusy));
        }
        if pure::ChiPlatformBinding::validate(binding).is_err() {
            return (w, Err(WireError::BadFlit));
        }
        w.local_node = binding.local_node;
        w.home_node = binding.home_node;
        w.widths = binding.widths;
        w.bank = LinkCreditBank {
            tx: [binding.cap; 3],
            rx: [binding.cap; 3],
            cap: binding.cap,
        };
        w.rx_snp_returns_owed = 0;
        w.rx_rsp_returns_owed = 0;
        w.rx_dat_returns_owed = 0;
        w.next_txn_id &= pure::ChiLinkWidths::txn_mask(binding.widths) as u16;
        (w, Ok(()))
    }

    /// Legacy platform binding form: production widths, with
    /// the historical cap clamp into the snoop-slot bound.
    /// Delegates to `configure_binding_step`, so the down-
    /// and-idle rule and the atomic install are one path.
    pub fn configure_step(
        self,
        local_node: u16,
        home_node: u16,
        cap: u8,
    ) -> (Self, Result<(), WireError>) {
        pure::ChiSnoopWire::configure_binding_step(
            self,
            ChiPlatformBinding {
                local_node,
                home_node,
                cap: cap.clamp(1, WIRE_SNOOP_SLOTS as u8),
                widths: ChiLinkWidths::PRODUCTION,
            },
        )
    }

    /// Activate only from `Down` (5.1): the credit bank
    /// resets to the configured cap and owed returns clear.
    /// `Down` is reachable only drained (deactivation
    /// completion) or initial/configured idle, so no live
    /// snoop/transaction identity or queued flit can be
    /// stranded by the reset. Activation in `Active` or
    /// `Deactivating` is refused counted (`LinkBusy`) with
    /// state and credits untouched.
    pub fn activate_step(self) -> (Self, Result<(), WireError>) {
        let mut w = self;
        if w.link_state != LinkState::Down {
            w.link_activate_refused += 1;
            return (w, Err(WireError::LinkBusy));
        }
        let cap = w.bank.cap;
        w.bank = LinkCreditBank {
            tx: [cap; 3],
            rx: [cap; 3],
            cap,
        };
        w.rx_snp_returns_owed = 0;
        w.rx_rsp_returns_owed = 0;
        w.rx_dat_returns_owed = 0;
        w.link_state = LinkState::Active;
        w.link_activations += 1;
        (w, Ok(()))
    }

    /// Deactivate request (5.1/6.4): in `Active` this enters
    /// `Deactivating` and returns `Ok` for the accepted
    /// request -- new offers stop, accepted work drains, and
    /// completion is the transition to `Down` (observe
    /// `link_state` / `link_deactivations_completed`), which
    /// is immediate when already drained. In `Down` it is
    /// idempotent `Ok` with no completion counted; in
    /// `Deactivating` it is already-in-progress (`LinkBusy`,
    /// counted, no duplicate request).
    pub fn deactivate_step(self) -> (Self, Result<(), WireError>) {
        let mut w = self;
        match w.link_state {
            LinkState::Down => (w, Ok(())),
            LinkState::Deactivating => {
                w.link_deactivate_refused += 1;
                (w, Err(WireError::LinkBusy))
            }
            LinkState::Active => {
                w.link_state = LinkState::Deactivating;
                w.link_deactivate_requests += 1;
                (
                    pure::ChiSnoopWire::maybe_complete_deactivation_step(w),
                    Ok(()),
                )
            }
        }
    }

    /// Drain owed RXSNP credit-return pulses (the platform
    /// drives LCRDV from these; there is no TXSNP channel to
    /// carry an LCrdReturn flit for this direction).
    pub fn take_rx_snp_credit_returns_step(self) -> (Self, u8) {
        let mut w = self;
        let n = w.rx_snp_returns_owed;
        w.rx_snp_returns_owed = 0;
        (pure::ChiSnoopWire::maybe_complete_deactivation_step(w), n)
    }

    /// RXSNP intake: decode one flit, allocate identity and
    /// slot, present the DUT seam request (a DVM part sets
    /// `dvm_valid` on the result). Every refusal returns the
    /// arrival credit except a credit overrun and a down
    /// link, which consumed none. In `Deactivating` a new
    /// snoop or DVM part would create a new obligation, so
    /// it is refused counted (`LinkDeactivating`) with the
    /// arrival credit returned like every other refusal;
    /// service for already-accepted snoops and DVM identities
    /// continues through `on_snoop_resp_step` /
    /// `on_dvm_resp_step` and drains to `Down`.
    pub fn rx_snp_step(self, words: [u64; 2]) -> (Self, Result<WireSnoopReq, WireError>) {
        let mut w = self;
        if w.link_state == LinkState::Down {
            w.proto_errors += 1;
            return (w, Err(WireError::LinkDown));
        }
        let rx_slot = RxChannel::Snp as usize;
        if w.bank.rx[rx_slot] == 0 {
            w.proto_errors += 1;
            return (w, Err(WireError::RxCreditExhausted));
        }
        w.bank.rx[rx_slot] -= 1;
        if w.link_state == LinkState::Deactivating {
            w.proto_errors += 1;
            w.deactivating_refused += 1;
            return (
                pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Snp),
                Err(WireError::LinkDeactivating),
            );
        }
        let flit = match pure::SnpFlit::decode_with(words, w.widths) {
            Ok(f) => f,
            Err(_) => {
                w.proto_errors += 1;
                return (
                    pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Snp),
                    Err(WireError::BadFlit),
                );
            }
        };
        if flit.opcode == SNP_OP_LCRD_RETURN {
            w.proto_errors += 1;
            return (
                pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Snp),
                Err(WireError::UnexpectedLcrdReturn),
            );
        }
        if flit.tgt_node != w.local_node {
            w.proto_errors += 1;
            if flit.opcode == SNP_OP_DVM {
                w.dvm_refused += 1;
            }
            return (
                pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Snp),
                Err(WireError::WrongTarget),
            );
        }
        if flit.opcode == SNP_OP_DVM {
            return pure::ChiSnoopWire::rx_dvm_step(w, flit);
        }
        if flit.addr & 63 != 0 {
            w.proto_errors += 1;
            return (
                pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Snp),
                Err(WireError::BadFlit),
            );
        }
        let (op, fwd) = match pure::SnoopOp::from_opcode(flit.opcode) {
            Some(v) => v,
            None => {
                w.proto_errors += 1;
                return (
                    pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Snp),
                    Err(WireError::BadFlit),
                );
            }
        };
        let mut i = 0usize;
        while i < WIRE_SNOOP_SLOTS {
            if w.slots[i].valid
                && w.slots[i].src_node == flit.src_node
                && w.slots[i].snoop_txn == flit.txn_id
            {
                w.proto_errors += 1;
                return (
                    pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Snp),
                    Err(WireError::DuplicateSnoop),
                );
            }
            i += 1;
        }
        // The wire identity space is shared: a snoop reusing
        // a live DVM identity is the same protocol error.
        let mut i = 0usize;
        while i < WIRE_DVM_SLOTS {
            if w.dvm_slots[i].valid
                && w.dvm_slots[i].src_node == flit.src_node
                && w.dvm_slots[i].snoop_txn == flit.txn_id
            {
                w.proto_errors += 1;
                return (
                    pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Snp),
                    Err(WireError::DuplicateSnoop),
                );
            }
            i += 1;
        }
        let mut slot_idx = WIRE_SNOOP_SLOTS;
        let mut i = 0usize;
        while i < WIRE_SNOOP_SLOTS {
            if !w.slots[i].valid && slot_idx == WIRE_SNOOP_SLOTS {
                slot_idx = i;
            }
            i += 1;
        }
        if slot_idx == WIRE_SNOOP_SLOTS {
            w.proto_errors += 1;
            return (
                pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Snp),
                Err(WireError::NoSnoopSlot),
            );
        }
        // Allocate the DUT identity: never the 0xFFFF release
        // sentinel, unique among live snoops and DVM
        // operations (one shared identity space).
        let mut id = w.next_id;
        loop {
            if id == 0xFFFF {
                id = 1;
            }
            if !pure::ChiSnoopWire::owns_snoop(w, id) && !pure::ChiSnoopWire::owns_dvm(w, id) {
                break;
            }
            id = id.wrapping_add(1);
        }
        w.next_id = id.wrapping_add(1);
        w.slots[slot_idx] = WireSlot {
            valid: true,
            snoop_id: id,
            src_node: flit.src_node,
            snoop_txn: flit.txn_id,
            qos: flit.qos,
            op,
            ret_to_src: flit.ret_to_src,
            fwd_valid: fwd,
            fwd_node: flit.fwd_node,
            fwd_txn: flit.fwd_txn,
            do_not_go_to_sd: flit.do_not_go_to_sd,
        };
        w.rx_snp_accepted += 1;
        (
            w,
            Ok(WireSnoopReq {
                space: flit.ns as u8,
                line_addr: flit.addr & !63,
                snoop_id: id,
                op,
                // Data obligation is identical for
                // return-to-source and forward; destination
                // is chosen at encode.
                ret_to_src: flit.ret_to_src || fwd,
                // Unique action permitted/preferred; PL2
                // decides Shared vs Unique (5.3 policy).
                prefer_unique_grant: op == SnoopOp::PreferUnique,
                do_not_go_to_sd: flit.do_not_go_to_sd,
                dvm_valid: false,
                dvm: WIRE_DVM_REQ_EMPTY,
            }),
        )
    }

    /// DVM part intake (5.3), entered from `rx_snp_step` with
    /// the arrival credit already consumed and the target
    /// checked: validate the payload packing, join a live
    /// identity or allocate one of the `WIRE_DVM_SLOTS`, and
    /// present the part on the DVM seam. Every refusal is
    /// counted, returns the arrival credit and retains any
    /// live identity. The first part of a new identity
    /// returns its credit on acceptance (identity storage
    /// secured); the joining part holds its credit until
    /// the completion frees the identity.
    fn rx_dvm_step(self, flit: SnpFlit) -> (Self, Result<WireSnoopReq, WireError>) {
        let mut w = self;
        let (op, part, tid) = match pure::SnpFlit::dvm_payload(flit) {
            Some(v) => v,
            None => {
                w.proto_errors += 1;
                w.dvm_refused += 1;
                return (
                    pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Snp),
                    Err(WireError::BadFlit),
                );
            }
        };
        // Join a live identity: both parts must agree on
        // operation, thread and address, and a part may
        // arrive only once.
        let mut i = 0usize;
        while i < WIRE_DVM_SLOTS {
            if w.dvm_slots[i].valid
                && w.dvm_slots[i].src_node == flit.src_node
                && w.dvm_slots[i].snoop_txn == flit.txn_id
            {
                if w.dvm_slots[i].op != op
                    || w.dvm_slots[i].tid != tid
                    || w.dvm_slots[i].addr != flit.addr
                {
                    w.proto_errors += 1;
                    w.dvm_refused += 1;
                    return (
                        pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Snp),
                        Err(WireError::BadFlit),
                    );
                }
                if (part == 0 && w.dvm_slots[i].part0) || (part == 1 && w.dvm_slots[i].part1) {
                    w.proto_errors += 1;
                    w.dvm_refused += 1;
                    return (
                        pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Snp),
                        Err(WireError::DuplicateDvm),
                    );
                }
                if part == 0 {
                    w.dvm_slots[i].part0 = true;
                } else {
                    w.dvm_slots[i].part1 = true;
                }
                let dvm_id = w.dvm_slots[i].dvm_id;
                w.rx_snp_accepted += 1;
                w.dvm_accepted += 1;
                return (
                    w,
                    Ok(WireSnoopReq {
                        space: 0,
                        line_addr: flit.addr,
                        snoop_id: dvm_id,
                        op: SnoopOp::Query,
                        ret_to_src: false,
                        prefer_unique_grant: false,
                        do_not_go_to_sd: false,
                        dvm_valid: true,
                        dvm: WireDvmReq {
                            dvm_id,
                            op,
                            part,
                            tid,
                            addr: flit.addr,
                        },
                    }),
                );
            }
            i += 1;
        }
        // A new identity may not reuse a live snoop identity.
        let mut i = 0usize;
        while i < WIRE_SNOOP_SLOTS {
            if w.slots[i].valid
                && w.slots[i].src_node == flit.src_node
                && w.slots[i].snoop_txn == flit.txn_id
            {
                w.proto_errors += 1;
                w.dvm_refused += 1;
                return (
                    pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Snp),
                    Err(WireError::DuplicateDvm),
                );
            }
            i += 1;
        }
        let mut slot_idx = WIRE_DVM_SLOTS;
        let mut i = 0usize;
        while i < WIRE_DVM_SLOTS {
            if !w.dvm_slots[i].valid && slot_idx == WIRE_DVM_SLOTS {
                slot_idx = i;
            }
            i += 1;
        }
        if slot_idx == WIRE_DVM_SLOTS {
            w.proto_errors += 1;
            w.dvm_refused += 1;
            return (
                pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Snp),
                Err(WireError::NoDvmSlot),
            );
        }
        // Allocate from the shared identity space: never the
        // 0xFFFF release sentinel, unique among live snoops
        // and DVM operations.
        let mut id = w.next_id;
        loop {
            if id == 0xFFFF {
                id = 1;
            }
            if !pure::ChiSnoopWire::owns_snoop(w, id) && !pure::ChiSnoopWire::owns_dvm(w, id) {
                break;
            }
            id = id.wrapping_add(1);
        }
        w.next_id = id.wrapping_add(1);
        w.dvm_slots[slot_idx] = WireDvmSlot {
            valid: true,
            dvm_id: id,
            src_node: flit.src_node,
            snoop_txn: flit.txn_id,
            qos: flit.qos,
            op,
            tid,
            addr: flit.addr,
            part0: part == 0,
            part1: part == 1,
        };
        w.rx_snp_accepted += 1;
        w.dvm_accepted += 1;
        (
            pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Snp),
            Ok(WireSnoopReq {
                space: 0,
                line_addr: flit.addr,
                snoop_id: id,
                op: SnoopOp::Query,
                ret_to_src: false,
                prefer_unique_grant: false,
                do_not_go_to_sd: false,
                dvm_valid: true,
                dvm: WireDvmReq {
                    dvm_id: id,
                    op,
                    part,
                    tid,
                    addr: flit.addr,
                },
            }),
        )
    }

    /// DUT completion encode: queue the TXRSP/TXDAT flits
    /// (all-or-nothing against queue storage), free the slot
    /// and return the RXSNP credit. `TxQueueFull` retains the
    /// slot so the caller retries the same completion.
    pub fn on_snoop_resp_step(self, resp: WireSnoopResp) -> (Self, Result<(), WireError>) {
        let mut w = self;
        let mut slot_idx = WIRE_SNOOP_SLOTS;
        let mut i = 0usize;
        while i < WIRE_SNOOP_SLOTS {
            if w.slots[i].valid
                && w.slots[i].snoop_id == resp.snoop_id
                && slot_idx == WIRE_SNOOP_SLOTS
            {
                slot_idx = i;
            }
            i += 1;
        }
        if slot_idx == WIRE_SNOOP_SLOTS {
            w.proto_errors += 1;
            return (w, Err(WireError::UnknownSnoopResp));
        }
        let slot = w.slots[slot_idx];
        // The response identities must fit the bound widths:
        // a target/source/txn outside them refuses counted
        // (`BadFlit`, slot retained) instead of queueing a
        // flit the bound encode would drop at pop.
        if !pure::ChiLinkWidths::fits_node(w.widths, slot.src_node)
            || !pure::ChiLinkWidths::fits_node(w.widths, w.local_node)
            || !pure::ChiLinkWidths::fits_txn(w.widths, slot.snoop_txn)
            || (slot.fwd_valid
                && (!pure::ChiLinkWidths::fits_node(w.widths, slot.fwd_node)
                    || !pure::ChiLinkWidths::fits_txn(w.widths, slot.fwd_txn)))
        {
            w.proto_errors += 1;
            return (w, Err(WireError::BadFlit));
        }
        if slot.do_not_go_to_sd && resp.final_state == CohState::SharedDirty {
            w.sd_suppression_owed += 1;
        }
        let suppress = resp.data_valid
            && !slot.ret_to_src
            && !slot.fwd_valid
            && !resp.dirty_transfer
            && (slot.op == SnoopOp::Unique
                || slot.op == SnoopOp::CleanInvalid
                || slot.op == SnoopOp::UniqueStash
                || slot.op == SnoopOp::PreferUnique);
        let send_data = resp.data_valid && !suppress;
        let need_rsp = if send_data && !slot.fwd_valid { 0 } else { 1 };
        let need_dat = if send_data { 2 } else { 0 };
        if w.tx_rsp_len + need_rsp > WIRE_TX_RSP_DEPTH
            || w.tx_dat_len + need_dat > WIRE_TX_DAT_DEPTH
        {
            return (w, Err(WireError::TxQueueFull));
        }
        if suppress {
            w.data_suppressed += 1;
        }
        if slot.op == SnoopOp::PreferUnique {
            if resp.final_state == CohState::Invalid {
                w.prefer_unique_unique_action += 1;
            } else {
                w.prefer_unique_shared_action += 1;
            }
        }
        let resp_code = pure::encode_resp(resp.final_state, resp.dirty_transfer && send_data);
        if send_data {
            let (tgt, txn, op) = if slot.fwd_valid {
                (slot.fwd_node, slot.fwd_txn, ChiDatOp::SnpRespDataFwded)
            } else {
                (slot.src_node, slot.snoop_txn, ChiDatOp::SnpRespData)
            };
            let mut beat = 0usize;
            while beat < 2 {
                let mut data = [0u64; 4];
                let mut wi = 0usize;
                while wi < 4 {
                    let off = beat.wrapping_mul(32).wrapping_add(wi.wrapping_mul(8));
                    let mut word = 0u64;
                    let mut b = 0usize;
                    while b < 8 {
                        word |= (resp.line_data[off.wrapping_add(b)] as u64)
                            .wrapping_shl(b.wrapping_mul(8) as u32);
                        b = b.wrapping_add(1);
                    }
                    data[wi] = word;
                    wi += 1;
                }
                let data_id = match pure::beat_data_id(beat) {
                    Some(v) => v,
                    None => 0,
                };
                let tail = (w.tx_dat_head + w.tx_dat_len) % WIRE_TX_DAT_DEPTH;
                w.tx_dat[tail] = DatFlit {
                    qos: slot.qos,
                    tgt_node: tgt,
                    src_node: w.local_node,
                    txn_id: txn,
                    op,
                    resp: resp_code,
                    resp_err: RespErr::Ok,
                    dbid: 0,
                    data_id,
                    be: u32::MAX,
                    data,
                };
                w.tx_dat_len += 1;
                beat += 1;
            }
        }
        if need_rsp == 1 {
            let tail = (w.tx_rsp_head + w.tx_rsp_len) % WIRE_TX_RSP_DEPTH;
            w.tx_rsp[tail] = RspFlit {
                qos: slot.qos,
                tgt_node: slot.src_node,
                src_node: w.local_node,
                txn_id: slot.snoop_txn,
                op: if slot.fwd_valid {
                    ChiRspOp::SnpRespFwded
                } else {
                    ChiRspOp::SnpResp
                },
                resp: resp_code,
                resp_err: RespErr::Ok,
                dbid: 0,
                pcrd_type: 0,
            };
            w.tx_rsp_len += 1;
        }
        w.slots[slot_idx] = WIRE_SLOT_EMPTY;
        (
            pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Snp),
            Ok(()),
        )
    }

    /// DVM completion encode (5.3): queue one TXRSP SnpResp
    /// with Resp=I to the source (CHI has no SnpDVMOpResp
    /// opcode), free the identity and return the held
    /// joining-part credit, exactly once. `TxQueueFull`
    /// retains the
    /// identity so the caller retries the same completion;
    /// an unknown or duplicate identity, a completion before
    /// both parts arrived, or an operation mismatch refuses
    /// counted and retains any live identity.
    pub fn on_dvm_resp_step(self, resp: WireDvmResp) -> (Self, Result<(), WireError>) {
        let mut w = self;
        let mut slot_idx = WIRE_DVM_SLOTS;
        let mut i = 0usize;
        while i < WIRE_DVM_SLOTS {
            if w.dvm_slots[i].valid
                && w.dvm_slots[i].dvm_id == resp.dvm_id
                && slot_idx == WIRE_DVM_SLOTS
            {
                slot_idx = i;
            }
            i += 1;
        }
        if slot_idx == WIRE_DVM_SLOTS {
            w.proto_errors += 1;
            w.dvm_refused += 1;
            return (w, Err(WireError::UnknownDvmResp));
        }
        let slot = w.dvm_slots[slot_idx];
        if !pure::ChiLinkWidths::fits_node(w.widths, slot.src_node)
            || !pure::ChiLinkWidths::fits_node(w.widths, w.local_node)
            || !pure::ChiLinkWidths::fits_txn(w.widths, slot.snoop_txn)
        {
            w.proto_errors += 1;
            w.dvm_refused += 1;
            return (w, Err(WireError::BadFlit));
        }
        if !slot.part0 || !slot.part1 || slot.op != resp.op {
            w.proto_errors += 1;
            w.dvm_refused += 1;
            return (w, Err(WireError::ProtocolError));
        }
        if w.tx_rsp_len + 1 > WIRE_TX_RSP_DEPTH {
            return (w, Err(WireError::TxQueueFull));
        }
        let tail = (w.tx_rsp_head + w.tx_rsp_len) % WIRE_TX_RSP_DEPTH;
        w.tx_rsp[tail] = RspFlit {
            qos: slot.qos,
            tgt_node: slot.src_node,
            src_node: w.local_node,
            txn_id: slot.snoop_txn,
            op: ChiRspOp::SnpResp,
            resp: pure::encode_resp(CohState::Invalid, false),
            resp_err: RespErr::Ok,
            dbid: 0,
            pcrd_type: 0,
        };
        w.tx_rsp_len += 1;
        w.dvm_slots[slot_idx] = WIRE_DVM_SLOT_EMPTY;
        w.dvm_completed += 1;
        (
            pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Snp),
            Ok(()),
        )
    }

    /// Send one queued TXRSP flit if the link is up and a
    /// TXRSP credit is available; otherwise hold it queued.
    /// Send one queued TXRSP flit if the link is not down
    /// (snoop responses and CompAcks drain through
    /// `Deactivating` on this channel's own credit pool) and
    /// a TXRSP credit is available; otherwise hold it queued.
    pub fn pop_tx_rsp_step(self) -> (Self, Option<u64>) {
        let mut w = self;
        while w.link_state != LinkState::Down && w.tx_rsp_len > 0 {
            let slot = TxChannel::Rsp as usize;
            if w.bank.tx[slot] == 0 {
                return (
                    pure::ChiSnoopWire::maybe_complete_deactivation_step(w),
                    None,
                );
            }
            w.bank.tx[slot] -= 1;
            let flit = w.tx_rsp[w.tx_rsp_head];
            w.tx_rsp_head = (w.tx_rsp_head + 1) % WIRE_TX_RSP_DEPTH;
            w.tx_rsp_len -= 1;
            match pure::RspFlit::encode_with(flit, w.widths) {
                Ok(word) => {
                    w.tx_rsp_sent += 1;
                    w = pure::ChiSnoopWire::pump_step(w);
                    return (
                        pure::ChiSnoopWire::maybe_complete_deactivation_step(w),
                        Some(word),
                    );
                }
                Err(_) => w.proto_errors += 1,
            }
        }
        (
            pure::ChiSnoopWire::maybe_complete_deactivation_step(w),
            None,
        )
    }

    /// Send one queued TXDAT beat under the same rule on the
    /// independent TXDAT credit pool: a stalled TXDAT pool
    /// holds data beats through `Deactivating` without
    /// blocking TXREQ/TXRSP drain (5.1 channel independence).
    pub fn pop_tx_dat_step(self) -> (Self, Option<[u64; 6]>) {
        let mut w = self;
        while w.link_state != LinkState::Down && w.tx_dat_len > 0 {
            let slot = TxChannel::Dat as usize;
            if w.bank.tx[slot] == 0 {
                return (
                    pure::ChiSnoopWire::maybe_complete_deactivation_step(w),
                    None,
                );
            }
            w.bank.tx[slot] -= 1;
            let flit = w.tx_dat[w.tx_dat_head];
            w.tx_dat_head = (w.tx_dat_head + 1) % WIRE_TX_DAT_DEPTH;
            w.tx_dat_len -= 1;
            match pure::DatFlit::encode_with(flit, w.widths) {
                Ok(words) => {
                    w.tx_dat_sent += 1;
                    w = pure::ChiSnoopWire::pump_step(w);
                    return (
                        pure::ChiSnoopWire::maybe_complete_deactivation_step(w),
                        Some(words),
                    );
                }
                Err(_) => w.proto_errors += 1,
            }
        }
        (
            pure::ChiSnoopWire::maybe_complete_deactivation_step(w),
            None,
        )
    }

    /// RXRSP intake (5.1/5.2): LCrdReturn replenishes one
    /// TXRSP credit; Comp/CompDBIDResp/RespSepData record the
    /// completion form, DBIDResp/DBIDRespOrd capture the write
    /// destination and enable the data phase, ReadReceipt is
    /// an ordering indication only, and RetryAck/PCrdGrant
    /// pair in either order into one AllowRetry=0 retry.
    /// Every arrival consumes one granted RX credit and
    /// returns it once the flit is consumed into slot state
    /// or refused; a down link and a credit overrun consume
    /// none. Refusals are counted, never silently dropped,
    /// and retain the live transaction. In `Deactivating`
    /// intake continues unchanged: LCrdReturn replenishes
    /// the TXRSP credit the drain needs, and every other
    /// form names a live transaction, so accepting it
    /// discharges accepted work and cannot create a new
    /// obligation.
    pub fn rx_rsp_step(self, word: u64) -> (Self, Result<(), WireError>) {
        let mut w = self;
        if w.link_state == LinkState::Down {
            w.proto_errors += 1;
            return (w, Err(WireError::LinkDown));
        }
        let rx_slot = RxChannel::Rsp as usize;
        if w.bank.rx[rx_slot] == 0 {
            w.proto_errors += 1;
            return (w, Err(WireError::RxCreditExhausted));
        }
        w.bank.rx[rx_slot] -= 1;
        let flit = match pure::RspFlit::decode_with(word, w.widths) {
            Ok(f) => f,
            Err(_) => {
                w.proto_errors += 1;
                return (
                    pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Rsp),
                    Err(WireError::BadFlit),
                );
            }
        };
        if flit.tgt_node != w.local_node {
            w.proto_errors += 1;
            return (
                pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Rsp),
                Err(WireError::WrongTarget),
            );
        }
        if flit.op == ChiRspOp::RespLCrdReturn {
            let slot = TxChannel::Rsp as usize;
            if w.bank.tx[slot] < w.bank.cap {
                w.bank.tx[slot] += 1;
            }
            return (
                pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Rsp),
                Ok(()),
            );
        }
        if flit.op == ChiRspOp::SnpResp
            || flit.op == ChiRspOp::SnpRespFwded
            || flit.op == ChiRspOp::CompAck
        {
            w.proto_errors += 1;
            return (
                pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Rsp),
                Err(WireError::UnexpectedRxRsp),
            );
        }
        let idx = pure::ChiSnoopWire::txn_index(w, flit.txn_id);
        if idx >= WIRE_TXN_SLOTS {
            w.proto_errors += 1;
            return (
                pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Rsp),
                Err(WireError::UnknownTxn),
            );
        }
        let slot = w.txns[idx];
        // A response to a request (or retry) still queued on
        // TXREQ cannot have been produced by the peer.
        if !slot.issued || slot.retry_queued {
            w.proto_errors += 1;
            return (
                pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Rsp),
                Err(WireError::ProtocolError),
            );
        }
        // Completion, receipt-source and protocol-credit forms
        // come from the home (the endpoint node of a mapped
        // NC transfer, else the configured default); DBID
        // forms may come from the subordinate that owns the
        // write buffer.
        let home = if slot.tgt_valid {
            slot.tgt_node
        } else {
            w.home_node
        };
        if (flit.op == ChiRspOp::Comp
            || flit.op == ChiRspOp::RespSepData
            || flit.op == ChiRspOp::RetryAck
            || flit.op == ChiRspOp::PCrdGrant)
            && flit.src_node != home
        {
            w.proto_errors += 1;
            return (
                pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Rsp),
                Err(WireError::WrongSource),
            );
        }
        // While a retry is outstanding the original request
        // was not accepted: only the credit pairing may arrive.
        if slot.retry_ack && flit.op != ChiRspOp::RetryAck && flit.op != ChiRspOp::PCrdGrant {
            w.proto_errors += 1;
            return (
                pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Rsp),
                Err(WireError::ProtocolError),
            );
        }
        let mut refusal = WireError::ProtocolError;
        let mut accepted = false;
        match flit.op {
            ChiRspOp::RetryAck => {
                if slot.retried || slot.retry_ack {
                    refusal = WireError::DuplicateResp;
                } else if slot.comp_received {
                    refusal = WireError::ProtocolError;
                } else if slot.pcrd_type_valid && slot.pcrd_type != flit.pcrd_type {
                    refusal = WireError::ProtocolError;
                } else {
                    w.txns[idx].retry_ack = true;
                    w.txns[idx].pcrd_type_valid = true;
                    w.txns[idx].pcrd_type = flit.pcrd_type;
                    if w.txns[idx].pcrd_granted {
                        w.txns[idx].retry_pending = true;
                    }
                    accepted = true;
                }
            }
            ChiRspOp::PCrdGrant => {
                if slot.retried {
                    // AllowRetry=0: no second retry cycle.
                    refusal = WireError::ProtocolError;
                } else if slot.pcrd_granted || slot.retry_pending {
                    refusal = WireError::DuplicateResp;
                } else if slot.pcrd_type_valid && slot.pcrd_type != flit.pcrd_type {
                    refusal = WireError::ProtocolError;
                } else {
                    w.txns[idx].pcrd_granted = true;
                    w.txns[idx].pcrd_type_valid = true;
                    w.txns[idx].pcrd_type = flit.pcrd_type;
                    if w.txns[idx].retry_ack {
                        w.txns[idx].retry_pending = true;
                    }
                    accepted = true;
                }
            }
            ChiRspOp::ReadReceipt => {
                if !pure::ChiSnoopWire::op_expect_data(slot.op) {
                    refusal = WireError::UnexpectedRxRsp;
                } else if slot.receipt {
                    refusal = WireError::DuplicateResp;
                } else {
                    w.txns[idx].receipt = true;
                    accepted = true;
                }
            }
            ChiRspOp::DBIDResp | ChiRspOp::DBIDRespOrd => {
                if !pure::ChiReqOp::expects_dbid(slot.op) {
                    refusal = WireError::ProtocolError;
                } else if slot.dbid_valid {
                    refusal = WireError::DuplicateResp;
                } else {
                    w.txns[idx].dbid_valid = true;
                    w.txns[idx].dbid = flit.dbid;
                    w.txns[idx].dbid_src = flit.src_node;
                    w.txns[idx].data_pending = true;
                    accepted = true;
                }
            }
            ChiRspOp::CompDBIDResp => {
                if !pure::ChiReqOp::expects_dbid(slot.op) {
                    refusal = WireError::ProtocolError;
                } else if slot.dbid_valid || slot.comp_received {
                    refusal = WireError::DuplicateResp;
                } else {
                    let (w2, ok) = pure::ChiSnoopWire::record_resp_step(
                        w,
                        idx,
                        flit.resp,
                        flit.resp_err,
                        flit.dbid,
                        true,
                    );
                    w = w2;
                    if ok {
                        w.txns[idx].dbid_valid = true;
                        w.txns[idx].dbid = flit.dbid;
                        w.txns[idx].dbid_src = flit.src_node;
                        w.txns[idx].data_pending = true;
                        w.txns[idx].comp_received = true;
                        w.txns[idx].comp_src = flit.src_node;
                        accepted = true;
                    }
                }
            }
            ChiRspOp::Comp => {
                if slot.comp_received {
                    refusal = WireError::DuplicateResp;
                } else if pure::ChiReqOp::expects_dbid(slot.op) && !slot.dbid_valid {
                    // A copyback completes with its buffer
                    // identity (CompDBIDResp) or after DBIDResp.
                    refusal = WireError::ProtocolError;
                } else {
                    let (w2, ok) = pure::ChiSnoopWire::record_resp_step(
                        w,
                        idx,
                        flit.resp,
                        flit.resp_err,
                        flit.dbid,
                        true,
                    );
                    w = w2;
                    if ok {
                        w.txns[idx].comp_received = true;
                        w.txns[idx].comp_src = flit.src_node;
                        accepted = true;
                    }
                }
            }
            ChiRspOp::RespSepData => {
                if !pure::ChiSnoopWire::op_expect_data(slot.op) {
                    refusal = WireError::ProtocolError;
                } else if slot.comp_received {
                    refusal = WireError::DuplicateResp;
                } else {
                    let (w2, ok) = pure::ChiSnoopWire::record_resp_step(
                        w,
                        idx,
                        flit.resp,
                        flit.resp_err,
                        flit.dbid,
                        true,
                    );
                    w = w2;
                    if ok {
                        w.txns[idx].comp_received = true;
                        w.txns[idx].comp_src = flit.src_node;
                        accepted = true;
                    }
                }
            }
            _ => {
                refusal = WireError::UnexpectedRxRsp;
            }
        }
        if !accepted {
            w.proto_errors += 1;
            return (
                pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Rsp),
                Err(refusal),
            );
        }
        w.rx_rsp_accepted += 1;
        w = pure::ChiSnoopWire::maybe_queue_crit_step(w, idx);
        w = pure::ChiSnoopWire::finalize_step(w, idx);
        w = pure::ChiSnoopWire::pump_step(w);
        (
            pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Rsp),
            Ok(()),
        )
    }

    /// RXDAT intake (5.1/5.2, 3.4): LCrdReturn replenishes
    /// one TXDAT credit; CompData beats assemble the fill line
    /// by DataID in either arrival order and carry the
    /// completion form, DataSepResp beats owe a separate
    /// response, and SnpRespDataFwded beats are forwarded fill
    /// data owing the home completion. The slot is the sink
    /// secured before the RX credit returns. Duplicate beats,
    /// unknown identities and state-inconsistent beats are
    /// refused counted with the transaction retained. In
    /// `Deactivating` intake continues unchanged for the
    /// same reason as RXRSP: LCrdReturn feeds TXDAT drain
    /// and data beats name a live transaction.
    pub fn rx_dat_step(self, words: [u64; 6]) -> (Self, Result<(), WireError>) {
        let mut w = self;
        if w.link_state == LinkState::Down {
            w.proto_errors += 1;
            return (w, Err(WireError::LinkDown));
        }
        let rx_slot = RxChannel::Dat as usize;
        if w.bank.rx[rx_slot] == 0 {
            w.proto_errors += 1;
            return (w, Err(WireError::RxCreditExhausted));
        }
        w.bank.rx[rx_slot] -= 1;
        let flit = match pure::DatFlit::decode_with(words, w.widths) {
            Ok(f) => f,
            Err(_) => {
                w.proto_errors += 1;
                return (
                    pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Dat),
                    Err(WireError::BadFlit),
                );
            }
        };
        if flit.tgt_node != w.local_node {
            w.proto_errors += 1;
            return (
                pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Dat),
                Err(WireError::WrongTarget),
            );
        }
        if flit.op == ChiDatOp::DataLCrdReturn {
            let slot = TxChannel::Dat as usize;
            if w.bank.tx[slot] < w.bank.cap {
                w.bank.tx[slot] += 1;
            }
            return (
                pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Dat),
                Ok(()),
            );
        }
        if flit.op != ChiDatOp::CompData
            && flit.op != ChiDatOp::DataSepResp
            && flit.op != ChiDatOp::SnpRespDataFwded
        {
            w.proto_errors += 1;
            return (
                pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Dat),
                Err(WireError::UnexpectedRxDat),
            );
        }
        let idx = pure::ChiSnoopWire::txn_index(w, flit.txn_id);
        if idx >= WIRE_TXN_SLOTS {
            w.proto_errors += 1;
            return (
                pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Dat),
                Err(WireError::UnknownTxn),
            );
        }
        let slot = w.txns[idx];
        if !slot.issued || slot.retry_queued || slot.retry_ack {
            w.proto_errors += 1;
            return (
                pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Dat),
                Err(WireError::ProtocolError),
            );
        }
        if !pure::ChiSnoopWire::op_expect_data(slot.op) {
            w.proto_errors += 1;
            return (
                pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Dat),
                Err(WireError::ProtocolError),
            );
        }
        let beat = match flit.data_id {
            0b00 => 0usize,
            0b10 => 1usize,
            _ => {
                w.proto_errors += 1;
                return (
                    pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Dat),
                    Err(WireError::BadFlit),
                );
            }
        };
        if slot.data_mask & (1u8 << beat) != 0 {
            w.proto_errors += 1;
            return (
                pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Dat),
                Err(WireError::DuplicateBeat),
            );
        }
        if pure::ChiSnoopWire::req_beat_mask(slot.op, slot.line_addr, slot.size) & (1u8 << beat)
            == 0
        {
            // A beat outside the exact NC span widens the
            // transfer (6.1); refused, transaction retained.
            w.proto_errors += 1;
            return (
                pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Dat),
                Err(WireError::ProtocolError),
            );
        }
        let (w2, ok) = pure::ChiSnoopWire::record_resp_step(
            w,
            idx,
            flit.resp,
            flit.resp_err,
            flit.dbid,
            flit.op != ChiDatOp::SnpRespDataFwded,
        );
        w = w2;
        if !ok {
            w.proto_errors += 1;
            return (
                pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Dat),
                Err(WireError::ProtocolError),
            );
        }
        let mut wi = 0usize;
        while wi < 4 {
            let off = beat.wrapping_mul(32).wrapping_add(wi.wrapping_mul(8));
            let mut b = 0usize;
            while b < 8 {
                w.txns[idx].line_data[off.wrapping_add(b)] =
                    (flit.data[wi].wrapping_shr(b.wrapping_mul(8) as u32) & 0xFF) as u8;
                b = b.wrapping_add(1);
            }
            wi += 1;
        }
        w.txns[idx].data_mask |= 1u8 << beat;
        if flit.op == ChiDatOp::CompData {
            w.txns[idx].comp_received = true;
            w.txns[idx].comp_src = flit.src_node;
        }
        w.rx_dat_accepted += 1;
        w = pure::ChiSnoopWire::maybe_queue_crit_step(w, idx);
        w = pure::ChiSnoopWire::finalize_step(w, idx);
        w = pure::ChiSnoopWire::pump_step(w);
        (
            pure::ChiSnoopWire::rx_credit_return_step(w, RxChannel::Dat),
            Ok(()),
        )
    }
}

/// Host/testbench form of the adapter: `&mut` wrappers over
/// the checked by-value steps above. CL bodies call the steps
/// through `pure::ChiSnoopWire::..._step`.
impl ChiSnoopWire {
    pub fn new(local_node: u16, home_node: u16, cap: u8) -> Self {
        let cap = cap.clamp(1, WIRE_SNOOP_SLOTS as u8);
        let mut w = Self::DEFAULT;
        w.local_node = local_node;
        w.home_node = home_node;
        w.bank = LinkCreditBank::new(cap);
        w
    }
    pub fn configure(&mut self, local_node: u16, home_node: u16, cap: u8) -> Result<(), WireError> {
        let (w, r) = self.configure_step(local_node, home_node, cap);
        *self = w;
        r
    }
    pub fn configure_binding(&mut self, binding: ChiPlatformBinding) -> Result<(), WireError> {
        let (w, r) = self.configure_binding_step(binding);
        *self = w;
        r
    }
    pub fn activate(&mut self) -> Result<(), WireError> {
        let (w, r) = self.activate_step();
        *self = w;
        r
    }
    pub fn deactivate(&mut self) -> Result<(), WireError> {
        let (w, r) = self.deactivate_step();
        *self = w;
        r
    }
    pub fn take_rx_snp_credit_returns(&mut self) -> u8 {
        let (w, n) = self.take_rx_snp_credit_returns_step();
        *self = w;
        n
    }
    pub fn rx_snp(&mut self, words: [u64; 2]) -> Result<WireSnoopReq, WireError> {
        let (w, r) = self.rx_snp_step(words);
        *self = w;
        r
    }
    pub fn on_snoop_resp(&mut self, resp: WireSnoopResp) -> Result<(), WireError> {
        let (w, r) = self.on_snoop_resp_step(resp);
        *self = w;
        r
    }
    pub fn on_dvm_resp(&mut self, resp: WireDvmResp) -> Result<(), WireError> {
        let (w, r) = self.on_dvm_resp_step(resp);
        *self = w;
        r
    }
    pub fn pop_tx_rsp(&mut self) -> Option<u64> {
        let (w, r) = self.pop_tx_rsp_step();
        *self = w;
        r
    }
    pub fn pop_tx_dat(&mut self) -> Option<[u64; 6]> {
        let (w, r) = self.pop_tx_dat_step();
        *self = w;
        r
    }
    pub fn rx_rsp(&mut self, word: u64) -> Result<(), WireError> {
        let (w, r) = self.rx_rsp_step(word);
        *self = w;
        r
    }
    pub fn rx_dat(&mut self, words: [u64; 6]) -> Result<(), WireError> {
        let (w, r) = self.rx_dat_step(words);
        *self = w;
        r
    }
    pub fn issue_txn(&mut self, req: WireTxnReq) -> Result<u16, WireError> {
        let (w, r) = self.issue_txn_step(req);
        *self = w;
        r
    }
    pub fn pop_tx_req(&mut self) -> Option<[u64; 2]> {
        let (w, r) = self.pop_tx_req_step();
        *self = w;
        r
    }
    pub fn pop_crit(&mut self) -> Option<WireCritBeat> {
        let (w, r) = self.pop_crit_step();
        *self = w;
        r
    }
    pub fn pop_completion(&mut self) -> Option<WireTxnDone> {
        let (w, r) = self.pop_completion_step();
        *self = w;
        r
    }
    pub fn take_completion(
        &mut self,
        grant_free: bool,
        update_free: bool,
        done_free: bool,
        held_valid: [bool; 3],
        held_line: [u64; 3],
    ) -> Option<WireTxnDone> {
        let (w, r) = self.take_completion_step(
            grant_free,
            update_free,
            done_free,
            held_valid,
            held_line,
        );
        *self = w;
        r
    }
    pub fn grant_tx_req_credit(&mut self, n: u8) {
        *self = self.grant_tx_req_credit_step(n);
    }
    pub fn take_rx_rsp_credit_returns(&mut self) -> u8 {
        let (w, n) = self.take_rx_rsp_credit_returns_step();
        *self = w;
        n
    }
    pub fn take_rx_dat_credit_returns(&mut self) -> u8 {
        let (w, n) = self.take_rx_dat_credit_returns_step();
        *self = w;
        n
    }
}
