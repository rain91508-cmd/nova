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
//! `SnoopPortCL` in the composed CPU.
//! Residue (named): wiring the endpoint map into the
//! `PL2CacheCL` NC scheduler (its `pure::endpoint_key` seam
//! keeps the fallback behaviour this map reproduces); TXREQ
//! issue and RXRSP/RXDAT transaction intake (only their
//! LCrdReturn forms are consumed here, to replenish TX
//! credits); DVM flit routing to the `ExtDvmReq` seam; link
//! deactivation handshake beyond refusing while busy.

use crate::cl::pl2_chi::{ChiReqOp, CohState, SnoopReq, TxChannel, PRODUCTION_PROFILE};
pub use crate::cl::pl2_chi::SnoopOp;
use ratchet::ClTrace;

/// Purity seam (Ratchet section 2): helpers a CL body may call
/// are spelled `pure::...` and checked here or in a
/// `#[cl_pure]` impl. Type re-exports only, per the checker.
#[ratchet::cl_pure]
pub mod pure {
    pub use super::{
        ChiDatOp, ChiRspOp, ChiSnoopWire, DatFlit, Packer, RespErr, RspFlit, SnoopOp, SnpFlit,
        Unpacker,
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
}
pub use pure::{beat_data_id, encode_resp};

/// Refusals from the encoding and endpoint-map layer. A refused
/// flit or NC target is a protocol/fault outcome, never a
/// truncated transfer or a widened access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlitError {
    BadFlit,
    BadEndpointMap,
    UnsupportedNcTarget,
    LinkCreditExhausted,
}

// ------------------------------------------- flit encoding (5.1/5.2, Q3a)
//
// Wire form for the six channels of section 5.1 (TXREQ/TXRSP/
// TXDAT out, RXRSP/RXDAT/RXSNP in; REQ/RSP/DAT/SNP flit kinds).
// Opcode values, the Resp/RespErr/Size/MemAttr encodings and the
// Order values are the CHI-E.b encodings. Field widths are the
// Q3a profile bound in PRODUCTION_PROFILE (NodeID 7, TxnID 10,
// DBID 10, PA 50, F = 32 data bytes per beat, 2 beats per line).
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
/// link-credit return and the DVM snoop (routed by begin_dvm).
pub const REQ_OP_LCRD_RETURN: u8 = 0x00;
pub const SNP_OP_LCRD_RETURN: u8 = 0x00;
pub const SNP_OP_DVM: u8 = 0x0D;

impl ChiReqOp {
    /// CHI-E.b REQ opcode (7 bits).
    pub fn opcode(self) -> u8 {
        use ChiReqOp::*;
        match self {
            ReadClean => 0x02,
            ReadNoSnp => 0x04,
            PCrdReturn => 0x05,
            ReadUnique => 0x07,
            CleanShared => 0x08,
            CleanInvalid => 0x09,
            MakeInvalid => 0x0A,
            CleanUnique => 0x0B,
            MakeUnique => 0x0C,
            Evict => 0x0D,
            WriteCleanFull => 0x17,
            WriteBackFull => 0x1B,
            WriteNoSnpPtl => 0x1C,
            WriteNoSnpFull => 0x1D,
        }
    }
    pub fn from_opcode(code: u8) -> Option<Self> {
        use ChiReqOp::*;
        Some(match code {
            0x02 => ReadClean,
            0x04 => ReadNoSnp,
            0x05 => PCrdReturn,
            0x07 => ReadUnique,
            0x08 => CleanShared,
            0x09 => CleanInvalid,
            0x0A => MakeInvalid,
            0x0B => CleanUnique,
            0x0C => MakeUnique,
            0x0D => Evict,
            0x17 => WriteCleanFull,
            0x1B => WriteBackFull,
            0x1C => WriteNoSnpPtl,
            0x1D => WriteNoSnpFull,
            _ => return None,
        })
    }
    /// Requests with a write-data phase gated on a DBID response
    /// (5.2): copyback/eviction-clean and uncached writes.
    pub fn expects_dbid(self) -> bool {
        matches!(
            self,
            ChiReqOp::WriteCleanFull
                | ChiReqOp::WriteBackFull
                | ChiReqOp::WriteNoSnpPtl
                | ChiReqOp::WriteNoSnpFull
        )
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
}

impl ChiRspOp {
    /// Responses that carry a DBID the requester must retain for
    /// the data phase (5.2), including the ordered form an
    /// ordered write stream waits for (6.2).
    pub fn carries_dbid(self) -> bool {
        matches!(
            self,
            ChiRspOp::CompDBIDResp | ChiRspOp::DBIDResp | ChiRspOp::DBIDRespOrd
        )
    }
    /// Ordering indications for an ordered stream (6.2): a read
    /// receipt (or ChiRspOp::RespSepData) and a DBID response. Neither
    /// completes the operation by itself.
    pub fn is_ordering_indication(self) -> bool {
        matches!(
            self,
            ChiRspOp::ReadReceipt
                | ChiRspOp::RespSepData
                | ChiRspOp::CompDBIDResp
                | ChiRspOp::DBIDResp
                | ChiRspOp::DBIDRespOrd
        )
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

pub fn decode_resp(code: u8) -> Option<(CohState, bool)> {
    let pass_dirty = code & 0b100 != 0;
    let state = match (code & 0b011, pass_dirty) {
        (0b000, _) => CohState::Invalid,
        (0b001, _) => CohState::SharedClean,
        // 110 is UD with dirty responsibility passing; plain 010
        // reads as UC (a retained UD shares the code).
        (0b010, true) => CohState::UniqueDirty,
        (0b010, false) => CohState::UniqueClean,
        (0b011, _) => CohState::SharedDirty,
        _ => return None,
    };
    Some((state, pass_dirty))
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

impl<const N: usize> Packer<N> {
    fn put(&mut self, value: u64, bits: u32) -> Result<(), FlitError> {
        match self.put_step(value, bits) {
            Ok(p) => {
                *self = p;
                Ok(())
            }
            Err(e) => Err(e),
        }
    }
    fn put_bool(&mut self, value: bool) -> Result<(), FlitError> {
        self.put(value as u64, 1)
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

impl<const N: usize> Unpacker<N> {
    fn get(&mut self, bits: u32) -> u64 {
        let (u, v) = self.get_step(bits);
        *self = u;
        v
    }
    fn get_bool(&mut self) -> bool {
        self.get(1) != 0
    }
    fn finish(&self) -> Result<(), FlitError> {
        // Every bit past the last field is reserved and zero.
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReqFlit {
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

impl ReqFlit {
    pub fn lcrd_return(src_node: u16, tgt_node: u16) -> Self {
        ReqFlit {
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
    pub fn op(&self) -> Option<ChiReqOp> {
        ChiReqOp::from_opcode(self.opcode)
    }
    pub fn is_lcrd_return(&self) -> bool {
        self.opcode == REQ_OP_LCRD_RETURN
    }
    pub fn encode(&self) -> Result<[u64; 2], FlitError> {
        if decode_size(self.size).is_none()
            || self.order > 0b11
            || (self.opcode != REQ_OP_LCRD_RETURN && ChiReqOp::from_opcode(self.opcode).is_none())
        {
            return Err(FlitError::BadFlit);
        }
        let mut p = Packer::<2>::new();
        p.put(self.qos as u64, 4)?;
        p.put(self.tgt_node as u64, NODE_ID_BITS)?;
        p.put(self.src_node as u64, NODE_ID_BITS)?;
        p.put(self.txn_id as u64, TXN_ID_BITS)?;
        p.put(self.return_node as u64, NODE_ID_BITS)?;
        p.put(self.return_txn as u64, TXN_ID_BITS)?;
        p.put(self.opcode as u64, 7)?;
        p.put(self.addr, PA_BITS)?;
        p.put(self.size as u64, 3)?;
        p.put(self.order as u64, 2)?;
        p.put(self.mem_attr as u64, 5)?;
        p.put_bool(self.allow_retry)?;
        p.put(self.pcrd_type as u64, 4)?;
        p.put_bool(self.exp_comp_ack)?;
        p.put_bool(self.excl)?;
        Ok(p.words)
    }
    pub fn decode(words: [u64; 2]) -> Result<Self, FlitError> {
        let mut u = Unpacker::<2>::new(words);
        let qos = u.get(4) as u8;
        let tgt_node = u.get(NODE_ID_BITS) as u16;
        let src_node = u.get(NODE_ID_BITS) as u16;
        let txn_id = u.get(TXN_ID_BITS) as u16;
        let return_node = u.get(NODE_ID_BITS) as u16;
        let return_txn = u.get(TXN_ID_BITS) as u16;
        let opcode = u.get(7) as u8;
        if opcode != REQ_OP_LCRD_RETURN && ChiReqOp::from_opcode(opcode).is_none() {
            return Err(FlitError::BadFlit);
        }
        let addr = u.get(PA_BITS);
        let size = u.get(3) as u8;
        let order = u.get(2) as u8;
        let mem_attr = u.get(5) as u8;
        let allow_retry = u.get_bool();
        let pcrd_type = u.get(4) as u8;
        let exp_comp_ack = u.get_bool();
        let excl = u.get_bool();
        u.finish()?;
        if decode_size(size).is_none() {
            return Err(FlitError::BadFlit);
        }
        Ok(ReqFlit {
            qos,
            tgt_node,
            src_node,
            txn_id,
            return_node,
            return_txn,
            opcode,
            addr,
            size,
            order,
            mem_attr,
            allow_retry,
            pcrd_type,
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
    pub fn encode(self) -> Result<u64, FlitError> {
        let p = pure::Packer::<1>::new();
        let p = pure::Packer::<1>::put_step(p, self.qos as u64, 4)?;
        let p = pure::Packer::<1>::put_step(p, self.tgt_node as u64, NODE_ID_BITS)?;
        let p = pure::Packer::<1>::put_step(p, self.src_node as u64, NODE_ID_BITS)?;
        let p = pure::Packer::<1>::put_step(p, self.txn_id as u64, TXN_ID_BITS)?;
        let p = pure::Packer::<1>::put_step(p, pure::ChiRspOp::opcode(self.op) as u64, 5)?;
        let p = pure::Packer::<1>::put_step(p, self.resp as u64, 3)?;
        let p = pure::Packer::<1>::put_step(p, pure::RespErr::code(self.resp_err) as u64, 2)?;
        let p = pure::Packer::<1>::put_step(p, self.dbid as u64, DBID_BITS)?;
        let p = pure::Packer::<1>::put_step(p, self.pcrd_type as u64, 4)?;
        Ok(p.words[0])
    }
    pub fn decode(word: u64) -> Result<Self, FlitError> {
        let u = pure::Unpacker::<1>::new([word]);
        let (u, qos) = pure::Unpacker::<1>::get_step(u, 4);
        let (u, tgt_node) = pure::Unpacker::<1>::get_step(u, NODE_ID_BITS);
        let (u, src_node) = pure::Unpacker::<1>::get_step(u, NODE_ID_BITS);
        let (u, txn_id) = pure::Unpacker::<1>::get_step(u, TXN_ID_BITS);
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
        let (u, dbid) = pure::Unpacker::<1>::get_step(u, DBID_BITS);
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
    pub fn encode(self) -> Result<[u64; 6], FlitError> {
        let p = pure::Packer::<1>::new();
        let p = pure::Packer::<1>::put_step(p, self.qos as u64, 4)?;
        let p = pure::Packer::<1>::put_step(p, self.tgt_node as u64, NODE_ID_BITS)?;
        let p = pure::Packer::<1>::put_step(p, self.src_node as u64, NODE_ID_BITS)?;
        let p = pure::Packer::<1>::put_step(p, self.txn_id as u64, TXN_ID_BITS)?;
        let p = pure::Packer::<1>::put_step(p, pure::ChiDatOp::opcode(self.op) as u64, 4)?;
        let p = pure::Packer::<1>::put_step(p, self.resp as u64, 3)?;
        let p = pure::Packer::<1>::put_step(p, pure::RespErr::code(self.resp_err) as u64, 2)?;
        let p = pure::Packer::<1>::put_step(p, self.dbid as u64, DBID_BITS)?;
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
    pub fn decode(words: [u64; 6]) -> Result<Self, FlitError> {
        let u = pure::Unpacker::<1>::new([words[0]]);
        let (u, qos) = pure::Unpacker::<1>::get_step(u, 4);
        let (u, tgt_node) = pure::Unpacker::<1>::get_step(u, NODE_ID_BITS);
        let (u, src_node) = pure::Unpacker::<1>::get_step(u, NODE_ID_BITS);
        let (u, txn_id) = pure::Unpacker::<1>::get_step(u, TXN_ID_BITS);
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
        let (u, dbid) = pure::Unpacker::<1>::get_step(u, DBID_BITS);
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
    pub fn encode(self) -> Result<[u64; 2], FlitError> {
        let p = pure::Packer::<2>::new();
        let p = pure::Packer::<2>::put_step(p, self.qos as u64, 4)?;
        let p = pure::Packer::<2>::put_step(p, self.tgt_node as u64, NODE_ID_BITS)?;
        let p = pure::Packer::<2>::put_step(p, self.src_node as u64, NODE_ID_BITS)?;
        let p = pure::Packer::<2>::put_step(p, self.txn_id as u64, TXN_ID_BITS)?;
        let p = pure::Packer::<2>::put_step(p, self.opcode as u64, 5)?;
        let p = pure::Packer::<2>::put_step(p, self.addr, PA_BITS)?;
        let p = pure::Packer::<2>::put_bool_step(p, self.ret_to_src)?;
        let p = pure::Packer::<2>::put_step(p, self.fwd_node as u64, NODE_ID_BITS)?;
        let p = pure::Packer::<2>::put_step(p, self.fwd_txn as u64, TXN_ID_BITS)?;
        let p = pure::Packer::<2>::put_bool_step(p, self.do_not_go_to_sd)?;
        Ok(p.words)
    }
    pub fn decode(words: [u64; 2]) -> Result<Self, FlitError> {
        let u = pure::Unpacker::<2>::new(words);
        let (u, qos) = pure::Unpacker::<2>::get_step(u, 4);
        let (u, tgt_node) = pure::Unpacker::<2>::get_step(u, NODE_ID_BITS);
        let (u, src_node) = pure::Unpacker::<2>::get_step(u, NODE_ID_BITS);
        let (u, txn_id) = pure::Unpacker::<2>::get_step(u, TXN_ID_BITS);
        let (u, opcode) = pure::Unpacker::<2>::get_step(u, 5);
        let (u, addr) = pure::Unpacker::<2>::get_step(u, PA_BITS);
        let (u, ret_to_src) = pure::Unpacker::<2>::get_bool_step(u);
        let (u, fwd_node) = pure::Unpacker::<2>::get_step(u, NODE_ID_BITS);
        let (u, fwd_txn) = pure::Unpacker::<2>::get_step(u, TXN_ID_BITS);
        let (u, do_not_go_to_sd) = pure::Unpacker::<2>::get_bool_step(u);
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
        Ok(SnpFlit {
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
}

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

#[derive(Clone, Debug)]
pub struct EndpointMap<const N: usize = 16> {
    ranges: [Option<EndpointRange>; N],
}

impl<const N: usize> Default for EndpointMap<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> EndpointMap<N> {
    pub fn new() -> Self {
        EndpointMap { ranges: [None; N] }
    }
    pub fn range_count(&self) -> usize {
        self.ranges.iter().filter(|r| r.is_some()).count()
    }
    /// Install one platform range. Rejects an empty or wrapping
    /// range, a home node outside the profile, a width outside
    /// the 16-byte slot payload (7.2), and any overlap with a
    /// live range in the same address space: one address names
    /// one endpoint, so a range cannot split across records
    /// for one source (6.2).
    pub fn add(&mut self, range: EndpointRange) -> Result<usize, FlitError> {
        if range.base >= range.limit
            || range.limit > (1u64 << PA_BITS)
            || range.home_node >= (1u16 << NODE_ID_BITS)
            || range.max_width == 0
            || range.max_width > 16
            || !range.max_width.is_power_of_two()
        {
            return Err(FlitError::BadEndpointMap);
        }
        for live in self.ranges.iter().flatten() {
            if live.space == range.space && range.base < live.limit && live.base < range.limit {
                return Err(FlitError::BadEndpointMap);
            }
        }
        let slot = self
            .ranges
            .iter()
            .position(|r| r.is_none())
            .ok_or(FlitError::BadEndpointMap)?;
        self.ranges[slot] = Some(range);
        Ok(slot)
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
        let device = match memory_type {
            0b001 => false,
            0b010 | 0b101 | 0b111 => true,
            _ => return Err(FlitError::UnsupportedNcTarget),
        };
        if size == 0 || size > 16 || pa >= (1u64 << PA_BITS) {
            return Err(FlitError::UnsupportedNcTarget);
        }
        let end = pa
            .checked_add(size as u64)
            .ok_or(FlitError::UnsupportedNcTarget)?;
        let hart_key = (hart as u64) & 0xFF;
        for (i, live) in self.ranges.iter().enumerate() {
            let Some(range) = live else { continue };
            if range.space != space || pa < range.base || pa >= range.limit {
                continue;
            }
            // The whole span must stay inside the one range;
            // the bridge partitions a logical transfer before
            // this lookup, never across endpoints (6.1).
            if end > range.limit
                || range.snoopable
                || size > range.max_width as usize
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

// ------------------------------------- snoop wire adapter (5.1-5.3, slice A)
//
// `ChiSnoopWire` is the RN-F link adapter for the snoop path:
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
//   target, duplicate identity, DVM) frees its slot at once,
//   so its credit returns immediately; an arrival with no
//   granted credit is a peer protocol error and returns
//   nothing.
// - TX flits consume one credit of their channel at send;
//   exhaustion is backpressure (the flit stays queued, never
//   dropped). The peer replenishes TXRSP/TXDAT credits with
//   LCrdReturn flits on RXRSP/RXDAT, consumed by
//   `rx_rsp_lcrd` / `rx_dat_lcrd`. Non-LCrdReturn RXRSP/RXDAT
//   intake and the TXREQ credit-return path are the next
//   slice; such flits are refused here, never silently
//   dropped. An LCrdReturn on RXSNP is unexpected (this RN-F
//   has no TXSNP channel) and is a protocol error.
// - Traffic is accepted only while the link is up (5.1);
//   deactivation is refused while snoops or TX flits are live
//   (the full deactivation handshake is residue).
//
// Identity (5.2): a snoop is identified on the wire by
// (src_node, txn_id); the adapter allocates the DUT-internal
// `snoop_id` (never the release sentinel, unique among live
// snoops) and retains src/fwd identity until the completion
// encodes. A second live snoop with the same wire identity is
// a protocol error; the original is retained.
//
// Forward variants: the DUT seam carries no forward target,
// so the adapter presents `ret_to_src || fwd` to the DUT --
// the snoop decision's data obligation is identical either
// way -- and owns the destination choice at encode time.
// `prefer_unique_grant` is presented false (SnoopOp::Shared action,
// always legal); the exclusive-sequence grant decision is
// residue. `do_not_go_to_sd` is recorded and counted when a
// retained SharedDirty outcome would need suppression the
// DUT does not yet perform (residue, named in the counter).
// RetToSrc=0 suppression is honored at the wire: clean data
// for the SnoopOp::Unique family with no forward target is suppressed
// to a SnpResp; dirty data always transfers.

/// DUT snoop slots the RXSNP credit grant is bounded by (5.3,
/// 7.2: eight slots).
pub const WIRE_SNOOP_SLOTS: usize = 8;
/// TX queue storage secured before a snoop slot frees (5.3).
/// Sized for every live snoop's worst case (1 RSP + 2 DAT)
/// with headroom for CompAck-class RSP traffic.
pub const WIRE_TX_RSP_DEPTH: usize = 16;
pub const WIRE_TX_DAT_DEPTH: usize = 32;
/// Default platform binding until the platform map supplies
/// node IDs and link capacity (1.5/7.2): node 1, cap 8.
pub const WIRE_DEFAULT_NODE: u16 = 1;
pub const WIRE_DEFAULT_CAP: u8 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub enum WireError {
    BadFlit,
    LinkDown,
    LinkBusy,
    WrongTarget,
    DuplicateSnoop,
    NoSnoopSlot,
    RxCreditExhausted,
    UnsupportedDvm,
    UnexpectedLcrdReturn,
    UnexpectedRxRsp,
    UnexpectedRxDat,
    UnknownSnoopResp,
    TxQueueFull,
}

/// Decoded RXSNP presented to the PL2 external-snoop seam.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct WireSnoopReq {
    pub line_addr: u64,
    pub snoop_id: u16,
    pub op: SnoopOp,
    pub ret_to_src: bool,
    pub prefer_unique_grant: bool,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct ChiSnoopWire {
    local_node: u16,
    link_up: bool,
    bank: LinkCreditBank,
    slots: [WireSlot; WIRE_SNOOP_SLOTS],
    next_id: u16,
    tx_rsp: [RspFlit; WIRE_TX_RSP_DEPTH],
    tx_rsp_head: usize,
    tx_rsp_len: usize,
    tx_dat: [DatFlit; WIRE_TX_DAT_DEPTH],
    tx_dat_head: usize,
    tx_dat_len: usize,
    rx_snp_returns_owed: u8,
    pub proto_errors: u64,
    pub rx_snp_accepted: u64,
    pub tx_rsp_sent: u64,
    pub tx_dat_sent: u64,
    pub dvm_refused: u64,
    pub data_suppressed: u64,
    pub sd_suppression_owed: u64,
}

#[ratchet::cl_pure]
impl ChiSnoopWire {
    pub const DEFAULT: Self = ChiSnoopWire {
        local_node: WIRE_DEFAULT_NODE,
        link_up: false,
        bank: LinkCreditBank {
            tx: [WIRE_DEFAULT_CAP; 3],
            rx: [WIRE_DEFAULT_CAP; 3],
            cap: WIRE_DEFAULT_CAP,
        },
        slots: [WIRE_SLOT_EMPTY; WIRE_SNOOP_SLOTS],
        next_id: 1,
        tx_rsp: [RSP_FLIT_EMPTY; WIRE_TX_RSP_DEPTH],
        tx_rsp_head: 0,
        tx_rsp_len: 0,
        tx_dat: [DAT_FLIT_EMPTY; WIRE_TX_DAT_DEPTH],
        tx_dat_head: 0,
        tx_dat_len: 0,
        rx_snp_returns_owed: 0,
        proto_errors: 0,
        rx_snp_accepted: 0,
        tx_rsp_sent: 0,
        tx_dat_sent: 0,
        dvm_refused: 0,
        data_suppressed: 0,
        sd_suppression_owed: 0,
    };

    pub fn link_up(self) -> bool {
        self.link_up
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

    fn return_rx_snp_credit_step(self) -> Self {
        let mut w = self;
        let slot = RxChannel::Snp as usize;
        if w.bank.rx[slot] < w.bank.cap {
            w.bank.rx[slot] += 1;
            w.rx_snp_returns_owed = w.rx_snp_returns_owed.saturating_add(1);
        }
        w
    }

    /// Platform binding (1.5/7.2): only while the link is down
    /// and idle, so a rebind cannot strand live identities or
    /// manufacture credits.
    pub fn configure_step(
        self,
        local_node: u16,
        cap: u8,
    ) -> (Self, Result<(), WireError>) {
        let mut w = self;
        if w.link_up
            || pure::ChiSnoopWire::live_snoops(w) > 0
            || w.tx_rsp_len > 0
            || w.tx_dat_len > 0
        {
            return (w, Err(WireError::LinkBusy));
        }
        if local_node >= (1u16 << NODE_ID_BITS) {
            return (w, Err(WireError::BadFlit));
        }
        let cap = cap.clamp(1, WIRE_SNOOP_SLOTS as u8);
        w.local_node = local_node;
        w.bank = LinkCreditBank {
            tx: [cap; 3],
            rx: [cap; 3],
            cap,
        };
        w.rx_snp_returns_owed = 0;
        (w, Ok(()))
    }

    pub fn activate_step(self) -> Self {
        let mut w = self;
        w.link_up = true;
        w
    }
    pub fn deactivate_step(self) -> (Self, Result<(), WireError>) {
        let mut w = self;
        if pure::ChiSnoopWire::live_snoops(w) > 0
            || w.tx_rsp_len > 0
            || w.tx_dat_len > 0
        {
            return (w, Err(WireError::LinkBusy));
        }
        w.link_up = false;
        (w, Ok(()))
    }

    /// Drain owed RXSNP credit-return pulses (the platform
    /// drives LCRDV from these; there is no TXSNP channel to
    /// carry an LCrdReturn flit for this direction).
    pub fn take_rx_snp_credit_returns_step(self) -> (Self, u8) {
        let mut w = self;
        let n = w.rx_snp_returns_owed;
        w.rx_snp_returns_owed = 0;
        (w, n)
    }

    /// RXSNP intake: decode one flit, allocate identity and
    /// slot, present the DUT seam request. Every refusal
    /// returns the arrival credit except a credit overrun and
    /// a down link, which consumed none.
    pub fn rx_snp_step(self, words: [u64; 2]) -> (Self, Result<WireSnoopReq, WireError>) {
        let mut w = self;
        if !w.link_up {
            w.proto_errors += 1;
            return (w, Err(WireError::LinkDown));
        }
        let rx_slot = RxChannel::Snp as usize;
        if w.bank.rx[rx_slot] == 0 {
            w.proto_errors += 1;
            return (w, Err(WireError::RxCreditExhausted));
        }
        w.bank.rx[rx_slot] -= 1;
        let flit = match pure::SnpFlit::decode(words) {
            Ok(f) => f,
            Err(_) => {
                w.proto_errors += 1;
                return (
                    pure::ChiSnoopWire::return_rx_snp_credit_step(w),
                    Err(WireError::BadFlit),
                );
            }
        };
        if flit.opcode == SNP_OP_LCRD_RETURN {
            w.proto_errors += 1;
            return (
                pure::ChiSnoopWire::return_rx_snp_credit_step(w),
                Err(WireError::UnexpectedLcrdReturn),
            );
        }
        if flit.opcode == SNP_OP_DVM {
            w.dvm_refused += 1;
            w.proto_errors += 1;
            return (
                pure::ChiSnoopWire::return_rx_snp_credit_step(w),
                Err(WireError::UnsupportedDvm),
            );
        }
        if flit.tgt_node != w.local_node {
            w.proto_errors += 1;
            return (
                pure::ChiSnoopWire::return_rx_snp_credit_step(w),
                Err(WireError::WrongTarget),
            );
        }
        if flit.addr & 63 != 0 {
            w.proto_errors += 1;
            return (
                pure::ChiSnoopWire::return_rx_snp_credit_step(w),
                Err(WireError::BadFlit),
            );
        }
        let (op, fwd) = match pure::SnoopOp::from_opcode(flit.opcode) {
            Some(v) => v,
            None => {
                w.proto_errors += 1;
                return (
                    pure::ChiSnoopWire::return_rx_snp_credit_step(w),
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
                    pure::ChiSnoopWire::return_rx_snp_credit_step(w),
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
                pure::ChiSnoopWire::return_rx_snp_credit_step(w),
                Err(WireError::NoSnoopSlot),
            );
        }
        // Allocate the DUT identity: never the 0xFFFF release
        // sentinel, unique among live snoops.
        let mut id = w.next_id;
        loop {
            if id == 0xFFFF {
                id = 1;
            }
            if !pure::ChiSnoopWire::owns_snoop(w, id) {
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
                line_addr: flit.addr & !63,
                snoop_id: id,
                op,
                // Data obligation is identical for
                // return-to-source and forward; destination
                // is chosen at encode.
                ret_to_src: flit.ret_to_src || fwd,
                prefer_unique_grant: false,
            }),
        )
    }

    /// DUT completion encode: queue the TXRSP/TXDAT flits
    /// (all-or-nothing against queue storage), free the slot
    /// and return the RXSNP credit. `TxQueueFull` retains the
    /// slot so the caller retries the same completion.
    pub fn on_snoop_resp_step(
        self,
        resp: WireSnoopResp,
    ) -> (Self, Result<(), WireError>) {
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
            pure::ChiSnoopWire::return_rx_snp_credit_step(w),
            Ok(()),
        )
    }

    /// Send one queued TXRSP flit if the link is up and a
    /// TXRSP credit is available; otherwise hold it queued.
    pub fn pop_tx_rsp_step(self) -> (Self, Option<u64>) {
        let mut w = self;
        while w.link_up && w.tx_rsp_len > 0 {
            let slot = TxChannel::Rsp as usize;
            if w.bank.tx[slot] == 0 {
                return (w, None);
            }
            w.bank.tx[slot] -= 1;
            let flit = w.tx_rsp[w.tx_rsp_head];
            w.tx_rsp_head = (w.tx_rsp_head + 1) % WIRE_TX_RSP_DEPTH;
            w.tx_rsp_len -= 1;
            match pure::RspFlit::encode(flit) {
                Ok(word) => {
                    w.tx_rsp_sent += 1;
                    return (w, Some(word));
                }
                Err(_) => w.proto_errors += 1,
            }
        }
        (w, None)
    }

    /// Send one queued TXDAT beat under the same rule on the
    /// independent TXDAT credit pool.
    pub fn pop_tx_dat_step(self) -> (Self, Option<[u64; 6]>) {
        let mut w = self;
        while w.link_up && w.tx_dat_len > 0 {
            let slot = TxChannel::Dat as usize;
            if w.bank.tx[slot] == 0 {
                return (w, None);
            }
            w.bank.tx[slot] -= 1;
            let flit = w.tx_dat[w.tx_dat_head];
            w.tx_dat_head = (w.tx_dat_head + 1) % WIRE_TX_DAT_DEPTH;
            w.tx_dat_len -= 1;
            match pure::DatFlit::encode(flit) {
                Ok(words) => {
                    w.tx_dat_sent += 1;
                    return (w, Some(words));
                }
                Err(_) => w.proto_errors += 1,
            }
        }
        (w, None)
    }

    /// RXRSP intake for this slice: only the LCrdReturn form,
    /// replenishing one TXRSP credit. Anything else belongs to
    /// the transaction-intake slice and is refused loudly.
    pub fn rx_rsp_lcrd_step(self, word: u64) -> (Self, Result<(), WireError>) {
        let mut w = self;
        match pure::RspFlit::decode(word) {
            Ok(f) => {
                if f.op == ChiRspOp::RespLCrdReturn {
                    let slot = TxChannel::Rsp as usize;
                    if w.bank.tx[slot] < w.bank.cap {
                        w.bank.tx[slot] += 1;
                    }
                    (w, Ok(()))
                } else {
                    w.proto_errors += 1;
                    (w, Err(WireError::UnexpectedRxRsp))
                }
            }
            Err(_) => {
                w.proto_errors += 1;
                (w, Err(WireError::BadFlit))
            }
        }
    }

    /// RXDAT intake for this slice: only the LCrdReturn form,
    /// replenishing one TXDAT credit.
    pub fn rx_dat_lcrd_step(self, words: [u64; 6]) -> (Self, Result<(), WireError>) {
        let mut w = self;
        match pure::DatFlit::decode(words) {
            Ok(f) => {
                if f.op == ChiDatOp::DataLCrdReturn {
                    let slot = TxChannel::Dat as usize;
                    if w.bank.tx[slot] < w.bank.cap {
                        w.bank.tx[slot] += 1;
                    }
                    (w, Ok(()))
                } else {
                    w.proto_errors += 1;
                    (w, Err(WireError::UnexpectedRxDat))
                }
            }
            Err(_) => {
                w.proto_errors += 1;
                (w, Err(WireError::BadFlit))
            }
        }
    }
}

/// Host/testbench form of the adapter: `&mut` wrappers over
/// the checked by-value steps above. CL bodies call the steps
/// through `pure::ChiSnoopWire::..._step`.
impl ChiSnoopWire {
    pub fn new(local_node: u16, cap: u8) -> Self {
        let cap = cap.clamp(1, WIRE_SNOOP_SLOTS as u8);
        let mut w = Self::DEFAULT;
        w.local_node = local_node;
        w.bank = LinkCreditBank::new(cap);
        w
    }
    pub fn configure(&mut self, local_node: u16, cap: u8) -> Result<(), WireError> {
        let (w, r) = self.configure_step(local_node, cap);
        *self = w;
        r
    }
    pub fn activate(&mut self) {
        *self = self.activate_step();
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
    pub fn rx_rsp_lcrd(&mut self, word: u64) -> Result<(), WireError> {
        let (w, r) = self.rx_rsp_lcrd_step(word);
        *self = w;
        r
    }
    pub fn rx_dat_lcrd(&mut self, words: [u64; 6]) -> Result<(), WireError> {
        let (w, r) = self.rx_dat_lcrd_step(words);
        *self = w;
        r
    }
}
