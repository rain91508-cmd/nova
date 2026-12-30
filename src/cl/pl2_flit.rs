//! CHI-E.b flit encoding + NC platform endpoint map for the PL2
//! RN-F (PL2 spec sections 1.5, 5, 6, 7.2; ADR-0007, ADR-0008;
//! DCache spec slice C). The control plane stays in
//! `pl2_chi.rs`; this module is its wire form and the platform
//! address-map seam the NC engine classifies against. It is a
//! separate module so parallel slices in `pl2_chi.rs` do not
//! collide with the encoding tables.
//!
//! Residue (named): wiring the endpoint map into the
//! `PL2CacheCL` NC scheduler (its `pure::endpoint_key` seam
//! keeps the fallback behaviour this map reproduces) and the
//! link controller that drives credits on the wire.

use crate::cl::pl2_chi::{ChiReqOp, CohState, SnoopOp, SnoopReq, TxChannel, PRODUCTION_PROFILE};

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

impl SnoopOp {
    /// CHI-E.b SNP opcode (5 bits). `fwd` selects the forward
    /// variant where CHI-E.b defines one; `None` where it does
    /// not (Query, CleanShared, CleanInvalid, MakeInvalid and
    /// the stash forms have no forward variant).
    pub fn opcode(self, fwd: bool) -> Option<u8> {
        use SnoopOp::*;
        Some(match (self, fwd) {
            (Shared, false) => 0x01,
            (Shared, true) => 0x11,
            (Clean, false) => 0x02,
            (Clean, true) => 0x12,
            (Once, false) => 0x03,
            (Once, true) => 0x13,
            (NotSharedDirty, false) => 0x04,
            (NotSharedDirty, true) => 0x14,
            (UniqueStash, false) => 0x05,
            (MakeInvalidStash, false) => 0x06,
            (Unique, false) => 0x07,
            (Unique, true) => 0x17,
            (CleanShared, false) => 0x08,
            (CleanInvalid, false) => 0x09,
            (MakeInvalid, false) => 0x0A,
            (StashUnique, false) => 0x0B,
            (StashShared, false) => 0x0C,
            (Query, false) => 0x10,
            (PreferUnique, false) => 0x15,
            (PreferUnique, true) => 0x16,
            _ => return None,
        })
    }
    /// Inverse of `opcode`. Link-credit return (0x00) and the
    /// DVM snoop (0x0D) have no SnoopOp form and return `None`.
    pub fn from_opcode(code: u8) -> Option<(Self, bool)> {
        use SnoopOp::*;
        Some(match code {
            0x01 => (Shared, false),
            0x02 => (Clean, false),
            0x03 => (Once, false),
            0x04 => (NotSharedDirty, false),
            0x05 => (UniqueStash, false),
            0x06 => (MakeInvalidStash, false),
            0x07 => (Unique, false),
            0x08 => (CleanShared, false),
            0x09 => (CleanInvalid, false),
            0x0A => (MakeInvalid, false),
            0x0B => (StashUnique, false),
            0x0C => (StashShared, false),
            0x10 => (Query, false),
            0x11 => (Shared, true),
            0x12 => (Clean, true),
            0x13 => (Once, true),
            0x14 => (NotSharedDirty, true),
            0x15 => (PreferUnique, false),
            0x16 => (PreferUnique, true),
            0x17 => (Unique, true),
            _ => return None,
        })
    }
}

/// RSP messages this RN-F sends or receives (5.1/5.2/5.3).
/// TagMatch, Persist/CompPersist, StashDone and CompCMO are not
/// in the PL2 profile and decode as protocol errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

impl ChiRspOp {
    /// CHI-E.b RSP opcode (5 bits).
    pub fn opcode(self) -> u8 {
        use ChiRspOp::*;
        match self {
            RespLCrdReturn => 0x0,
            SnpResp => 0x1,
            CompAck => 0x2,
            RetryAck => 0x3,
            Comp => 0x4,
            CompDBIDResp => 0x5,
            DBIDResp => 0x6,
            PCrdGrant => 0x7,
            ReadReceipt => 0x8,
            SnpRespFwded => 0x9,
            RespSepData => 0xB,
            DBIDRespOrd => 0xE,
        }
    }
    pub fn from_opcode(code: u8) -> Option<Self> {
        use ChiRspOp::*;
        Some(match code {
            0x0 => RespLCrdReturn,
            0x1 => SnpResp,
            0x2 => CompAck,
            0x3 => RetryAck,
            0x4 => Comp,
            0x5 => CompDBIDResp,
            0x6 => DBIDResp,
            0x7 => PCrdGrant,
            0x8 => ReadReceipt,
            0x9 => SnpRespFwded,
            0xB => RespSepData,
            0xE => DBIDRespOrd,
            _ => return None,
        })
    }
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
    /// receipt (or RespSepData) and a DBID response. Neither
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

impl ChiDatOp {
    /// CHI-E.b DAT opcode (4 bits).
    pub fn opcode(self) -> u8 {
        use ChiDatOp::*;
        match self {
            DataLCrdReturn => 0x0,
            SnpRespData => 0x1,
            CopyBackWrData => 0x2,
            NonCopyBackWrData => 0x3,
            CompData => 0x4,
            SnpRespDataPtl => 0x5,
            SnpRespDataFwded => 0x6,
            WriteDataCancel => 0x7,
            DataSepResp => 0xB,
            NCBWrDataCompAck => 0xC,
        }
    }
    pub fn from_opcode(code: u8) -> Option<Self> {
        use ChiDatOp::*;
        Some(match code {
            0x0 => DataLCrdReturn,
            0x1 => SnpRespData,
            0x2 => CopyBackWrData,
            0x3 => NonCopyBackWrData,
            0x4 => CompData,
            0x5 => SnpRespDataPtl,
            0x6 => SnpRespDataFwded,
            0x7 => WriteDataCancel,
            0xB => DataSepResp,
            0xC => NCBWrDataCompAck,
            _ => return None,
        })
    }
}

/// RespErr field (2 bits). EXOK is the exclusive-monitor verdict
/// an NC LR/SC returns in `exok` (6.3); DERR/NDERR are the data
/// and non-data error forms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RespErr {
    Ok,
    ExOk,
    DataError,
    NonDataError,
}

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

/// Resp field (3 bits): bit 2 is PassDirty, bits 1:0 name the
/// state (I=00, SC=01, UC/UD=10, SD=11). The encoding cannot
/// distinguish a retained UD from UC without PassDirty; the
/// flit carries the raw code so pack/unpack stays exact, and
/// this pair is the interpretation the snoopee tables use.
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

/// DataID for a full-line beat under F = 32: DataID names the
/// 16-byte chunk, so the two 32-byte beats are 0b00 and 0b10.
pub fn beat_data_id(beat: usize) -> Option<u8> {
    match beat {
        0 => Some(0b00),
        1 => Some(0b10),
        _ => None,
    }
}

// Packed-word helpers. `put` range-checks every field; `get`
// reads it back; `finish` proves the reserved tail is zero.
struct Packer<const N: usize> {
    words: [u64; N],
    pos: u32,
}

impl<const N: usize> Packer<N> {
    fn new() -> Self {
        Packer {
            words: [0; N],
            pos: 0,
        }
    }
    fn put(&mut self, value: u64, bits: u32) -> Result<(), FlitError> {
        if bits < 64 && value >> bits != 0 {
            return Err(FlitError::BadFlit);
        }
        let word = (self.pos / 64) as usize;
        let shift = self.pos % 64;
        if word >= N {
            return Err(FlitError::BadFlit);
        }
        self.words[word] |= value << shift;
        if shift + bits > 64 {
            if word + 1 >= N {
                return Err(FlitError::BadFlit);
            }
            self.words[word + 1] |= value >> (64 - shift);
        }
        self.pos += bits;
        Ok(())
    }
    fn put_bool(&mut self, value: bool) -> Result<(), FlitError> {
        self.put(value as u64, 1)
    }
}

struct Unpacker<const N: usize> {
    words: [u64; N],
    pos: u32,
}

impl<const N: usize> Unpacker<N> {
    fn new(words: [u64; N]) -> Self {
        Unpacker { words, pos: 0 }
    }
    fn get(&mut self, bits: u32) -> u64 {
        let word = (self.pos / 64) as usize;
        let shift = self.pos % 64;
        let mut value = if word < N {
            self.words[word] >> shift
        } else {
            0
        };
        if shift + bits > 64 && word + 1 < N {
            value |= self.words[word + 1] << (64 - shift);
        }
        self.pos += bits;
        if bits >= 64 {
            value
        } else {
            value & ((1u64 << bits) - 1)
        }
    }
    fn get_bool(&mut self) -> bool {
        self.get(1) != 0
    }
    fn finish(&self) -> Result<(), FlitError> {
        // Every bit past the last field is reserved and zero.
        let mut pos = self.pos;
        while pos < (N as u32) * 64 {
            let word = (pos / 64) as usize;
            let shift = pos % 64;
            if self.words[word] >> shift != 0 {
                return Err(FlitError::BadFlit);
            }
            pos = (word as u32 + 1) * 64;
        }
        Ok(())
    }
}

/// REQ flit (TXREQ): acquisition, permission, copyback,
/// eviction, maintenance, uncached transfer, protocol-credit
/// return and link-credit return (5.1). `return_node` /
/// `return_txn` name the CompAck target where the flow requires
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
/// CompAck, completion, DBID, receipt, retry and protocol
/// credit (5.1/5.2). `dbid` is meaningful on the DBID-carrying
/// responses; `pcrd_type` on RetryAck/PCrdGrant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    pub fn encode(&self) -> Result<u64, FlitError> {
        let mut p = Packer::<1>::new();
        p.put(self.qos as u64, 4)?;
        p.put(self.tgt_node as u64, NODE_ID_BITS)?;
        p.put(self.src_node as u64, NODE_ID_BITS)?;
        p.put(self.txn_id as u64, TXN_ID_BITS)?;
        p.put(self.op.opcode() as u64, 5)?;
        p.put(self.resp as u64, 3)?;
        p.put(self.resp_err.code() as u64, 2)?;
        p.put(self.dbid as u64, DBID_BITS)?;
        p.put(self.pcrd_type as u64, 4)?;
        Ok(p.words[0])
    }
    pub fn decode(word: u64) -> Result<Self, FlitError> {
        let mut u = Unpacker::<1>::new([word]);
        let qos = u.get(4) as u8;
        let tgt_node = u.get(NODE_ID_BITS) as u16;
        let src_node = u.get(NODE_ID_BITS) as u16;
        let txn_id = u.get(TXN_ID_BITS) as u16;
        let op = ChiRspOp::from_opcode(u.get(5) as u8).ok_or(FlitError::BadFlit)?;
        let resp = u.get(3) as u8;
        let resp_err = RespErr::from_code(u.get(2) as u8).ok_or(FlitError::BadFlit)?;
        let dbid = u.get(DBID_BITS) as u16;
        let pcrd_type = u.get(4) as u8;
        u.finish()?;
        Ok(RspFlit {
            qos,
            tgt_node,
            src_node,
            txn_id,
            op,
            resp,
            resp_err,
            dbid,
            pcrd_type,
        })
    }
}

/// DAT flit (TXDAT out, RXDAT in): one F = 32-byte beat with its
/// byte enables. `txn_id` correlates read/snoop data; `dbid`
/// names the write buffer a DBID response granted (5.2).
/// Packed form: header word, byte-enable word, four data words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    pub fn encode(&self) -> Result<[u64; 6], FlitError> {
        let mut p = Packer::<1>::new();
        p.put(self.qos as u64, 4)?;
        p.put(self.tgt_node as u64, NODE_ID_BITS)?;
        p.put(self.src_node as u64, NODE_ID_BITS)?;
        p.put(self.txn_id as u64, TXN_ID_BITS)?;
        p.put(self.op.opcode() as u64, 4)?;
        p.put(self.resp as u64, 3)?;
        p.put(self.resp_err.code() as u64, 2)?;
        p.put(self.dbid as u64, DBID_BITS)?;
        p.put(self.data_id as u64, 2)?;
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
        let mut u = Unpacker::<1>::new([words[0]]);
        let qos = u.get(4) as u8;
        let tgt_node = u.get(NODE_ID_BITS) as u16;
        let src_node = u.get(NODE_ID_BITS) as u16;
        let txn_id = u.get(TXN_ID_BITS) as u16;
        let op = ChiDatOp::from_opcode(u.get(4) as u8).ok_or(FlitError::BadFlit)?;
        let resp = u.get(3) as u8;
        let resp_err = RespErr::from_code(u.get(2) as u8).ok_or(FlitError::BadFlit)?;
        let dbid = u.get(DBID_BITS) as u16;
        let data_id = u.get(2) as u8;
        u.finish()?;
        if words[1] >> 32 != 0 {
            return Err(FlitError::BadFlit);
        }
        Ok(DatFlit {
            qos,
            tgt_node,
            src_node,
            txn_id,
            op,
            resp,
            resp_err,
            dbid,
            data_id,
            be: words[1] as u32,
            data: [words[2], words[3], words[4], words[5]],
        })
    }
}

/// SNP flit (RXSNP in): snoop address, operation, source,
/// identity, forward target and control (5.1/5.3). The opcode
/// stays raw because link-credit return and the DVM snoop have
/// no SnoopOp form; `snoop_op` interprets the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    pub fn encode(&self) -> Result<[u64; 2], FlitError> {
        let mut p = Packer::<2>::new();
        p.put(self.qos as u64, 4)?;
        p.put(self.tgt_node as u64, NODE_ID_BITS)?;
        p.put(self.src_node as u64, NODE_ID_BITS)?;
        p.put(self.txn_id as u64, TXN_ID_BITS)?;
        p.put(self.opcode as u64, 5)?;
        p.put(self.addr, PA_BITS)?;
        p.put_bool(self.ret_to_src)?;
        p.put(self.fwd_node as u64, NODE_ID_BITS)?;
        p.put(self.fwd_txn as u64, TXN_ID_BITS)?;
        p.put_bool(self.do_not_go_to_sd)?;
        Ok(p.words)
    }
    pub fn decode(words: [u64; 2]) -> Result<Self, FlitError> {
        let mut u = Unpacker::<2>::new(words);
        let qos = u.get(4) as u8;
        let tgt_node = u.get(NODE_ID_BITS) as u16;
        let src_node = u.get(NODE_ID_BITS) as u16;
        let txn_id = u.get(TXN_ID_BITS) as u16;
        let opcode = u.get(5) as u8;
        let addr = u.get(PA_BITS);
        let ret_to_src = u.get_bool();
        let fwd_node = u.get(NODE_ID_BITS) as u16;
        let fwd_txn = u.get(TXN_ID_BITS) as u16;
        let do_not_go_to_sd = u.get_bool();
        u.finish()?;
        // Unknown snoop opcodes are protocol errors; credit
        // return and DVM are the two non-SnoopOp forms.
        if opcode != SNP_OP_LCRD_RETURN
            && opcode != SNP_OP_DVM
            && SnoopOp::from_opcode(opcode).is_none()
        {
            return Err(FlitError::BadFlit);
        }
        Ok(SnpFlit {
            qos,
            tgt_node,
            src_node,
            txn_id,
            opcode,
            addr,
            ret_to_src,
            fwd_node,
            fwd_txn,
            do_not_go_to_sd,
        })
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
// so a full REQ queue cannot block a snoop response or CompAck
// (5.1). TX credits are consumed at send and replenished by
// the peer's LCrdReturn flits; RX credits are the capacity
// this RN-F grants the peer, consumed as flits arrive and
// returned (an LCrdReturn owed) as slots free. RXSNP capacity
// is granted only for available snoop slots (5.3); the caller
// sizes `cap` and calls `rx_return` on slot release. Protocol
// credits (RetryAck/PCrdGrant) are separate and stay in the
// transaction tracker (5.2).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RxChannel {
    Rsp,
    Dat,
    Snp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
