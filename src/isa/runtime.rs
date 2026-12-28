//! Hand-written helpers for the ISA seam. The generated code is
//! self-contained; this module carries the decode-parameter
//! convention and a zeroed [`SysState`] constructor for tests and
//! non-CL callers. The owner must fill every field that legality
//! reads (privilege, status/envcfg CSRs, `enables.cur` derived from
//! misa/FS/VS/envcfg, platform pending, seed entropy) before calling
//! the P2 compute entries; zero is a starting point, not a reset
//! state.

/// `rv_type` encoding used by the decode API: 1 = RV64, 0 = RV32.
pub const RV64: u8 = 1;
/// `rv_type` encoding used by the decode API: 1 = RV64, 0 = RV32.
pub const RV32: u8 = 0;

pub use self::pure::{misa_from_enables, sys_state_zero};

// =====================================================================
// FP runtime: exact integer replacement for the Berkeley SoftFloat
// externals declared in `sail/model/core/softfloat_interface.sail`
// (67 vals). One `pub` pure function per Sail val, named snake_case
// after it (`riscv_f32MulAdd` -> `riscv_f32_mul_add`,
// `riscv_f32ToUi32` -> `riscv_f32_to_ui32`, `riscv_f32ToBF16` ->
// `riscv_f32_to_bf16`, `riscv_f32roundToInt` ->
// `riscv_f32_round_to_int`).
//
// Types follow the generated-code Bits lowering (smallest unsigned
// integer holding the width): `bits_rm`/`bits_fflags` are `u8`,
// `bits_H`/`bits_BF16`/`bits_W`/`bits_WU` results are `u16`/`u32`,
// `bits_S` is `u32`, `bits_D`/`bits_L`/`bits_LU` are `u64`.
// Integer operands/results are raw two's-complement bit patterns of
// the stated width. Every function returns `(fflags, result)`.
//
// Configuration replicated from `sail/c_emulator/riscv_softfloat.cpp`
// plus the RISC-V specialization of Berkeley SoftFloat 3e (pinned
// afdc157 in `sail/dependencies/softfloat/CMakeLists.txt`):
// - `rm` is passed straight to `softfloat_roundingMode`, and the
//   Sail/RISC-V encoding (fext_insts.sail `encdec_rounding_mode`)
//   coincides with SoftFloat's: 0 RNE, 1 RTZ, 2 RDN, 3 RUP, 4 RMM.
//   7 (DYN) must be resolved by the caller; 5/6 are invalid in
//   RISC-V. Any other value is treated as RNE here.
// - `fflags` is `softfloat_exceptionFlags` verbatim, which coincides
//   with the RISC-V fflags layout: NV=16, DZ=8, OF=4, UF=2, NX=1.
// - Tininess is detected after rounding
//   (`init_detectTininess softfloat_tininess_afterRounding` in
//   source/RISCV/specialize.h; riscv_softfloat.cpp never overrides
//   `softfloat_detectTininess`): UF is raised when the result
//   rounded to destination precision with unbounded exponent range
//   is still below 2^emin (tiny) and the destination rounding is
//   inexact. So a value just below the smallest normal that rounds
//   up to it can still raise UF|NX, unless it is at/above the
//   midpoint below the smallest normal (for the rounding mode).
// - NaN results are always the canonical NaN of the destination
//   format (positive quiet, zero payload: f16 0x7e00, bf16 0x7fc0,
//   f32 0x7fc00000, f64 0x7ff8000000000000); the RISC-V
//   `softfloat_propagateNaN*UI` / common-NaN conversions discard
//   sign and payload. NV is raised iff an input is a signaling NaN
//   (or the operation is invalid for non-NaN inputs).
// - FP-to-integer conversion rounds first, then range-checks
//   (s_roundToI32.c / s_roundToUI32.c): an out-of-range rounded
//   result raises NV only (no NX) and saturates per specialize.h
//   (positive/NaN -> max, negative -> min for signed, 0 for
//   unsigned; NaN -> max for both).
// - `round_to_int`'s `exact` argument is SoftFloat's: NX is raised
//   for a discarded fraction only when `exact` is true (Zfa
//   fround passes false, froundnx passes true). No UF is raised.
//
// Design: every finite operand unpacks to sign, a <=53-bit
// significand and an LSB exponent (value = sig * 2^exp). Add/sub
// and mul-add align exact significands in a fixed [u64; 72]
// sign-magnitude integer (4608 bits; the f64 FMA span from product
// LSB 2^-2148 to addend MSB 2^1024 needs 3172), mul is an exact
// u128 product, div/sqrt produce a >=62-bit floor significand plus
// a sticky bit from the exact remainder. All paths funnel into one
// `fp_round_pack`, which rounds once to the destination precision
// (reduced for subnormals) and derives OF/UF/NX. No host floating
// point and no heap anywhere in this section; arithmetic is spelled
// wrapping so the section is `cl_pure`-compatible.
// =====================================================================

#[ratchet::cl_pure]
pub mod pure {
    use crate::isa::gen::phased::pure::{
        CountSmcntrpmf, Counteren, Counterin, Enables, Fcsr, HEnvcfg, Hstateen0, Hstateen1,
        Hstateen2, Hstateen3, Hstatus, MContext, MEnvcfg, Mcause, Medeleg, Minterrupts, Misa,
        Mstateen0, Mstateen1, Mstateen2, Mstateen3, Mstatus, Mtvec, Priv, SContext, SEnvcfg,
        Seccfg, Sstateen0, Sstateen1, Sstateen2, Sstateen3, SysState, TControl, TDisabled,
        TExtra, TInfo, Trigger, Vcsr, Vtype,
    };

    /// misa bits implied by an `Enables` currentlyEnabled set (MXL=2 for
    /// RV64, 1 for RV32; I always present).
    pub fn misa_from_enables(enables: &Enables) -> Misa {
        let cur = &enables.cur;
        let mut bits: u64 = if enables.xlen == 32 {
            1u64.wrapping_shl(30)
        } else {
            2u64.wrapping_shl(62)
        };
        bits |= 1u64.wrapping_shl(8); // I
        if cur.a { bits |= 1u64.wrapping_shl(0); }
        if cur.b { bits |= 1u64.wrapping_shl(1); }
        if cur.c { bits |= 1u64.wrapping_shl(2); }
        if cur.d { bits |= 1u64.wrapping_shl(3); }
        if cur.f { bits |= 1u64.wrapping_shl(5); }
        if cur.h { bits |= 1u64.wrapping_shl(7); }
        if cur.m { bits |= 1u64.wrapping_shl(12); }
        if cur.s { bits |= 1u64.wrapping_shl(18); }
        if cur.u { bits |= 1u64.wrapping_shl(20); }
        if cur.v { bits |= 1u64.wrapping_shl(21); }
        Misa { bits }
    }

    /// Zeroed snapshot at `priv` with `enables` and the misa they imply.
    /// All CSR/status fields are zero; triggers are disabled.
    pub fn sys_state_zero(enables: Enables, priv_: Priv) -> SysState {
        let misa = misa_from_enables(&enables);
        SysState {
            priv_,
            enables,
            pc: 0,
            next_pc: 0,
            cur_inst: 0,
            misa,
            mstatus: Mstatus { bits: 0 },
            hstatus: Hstatus { bits: 0 },
            vsstatus: Mstatus { bits: 0 },
            menvcfg: MEnvcfg { bits: 0 },
            senvcfg: SEnvcfg { bits: 0 },
            henvcfg: HEnvcfg { bits: 0 },
            mseccfg: Seccfg { bits: 0 },
            mie: Minterrupts { bits: 0 },
            mip: Minterrupts { bits: 0 },
            hvip: Minterrupts { bits: 0 },
            medeleg: Medeleg { bits: 0 },
            mideleg: Minterrupts { bits: 0 },
            hedeleg: Medeleg { bits: 0 },
            hideleg: Minterrupts { bits: 0 },
            hgeie: 0,
            vsie: 0,
            vsip: 0,
            mcounteren: Counteren { bits: 0 },
            scounteren: Counteren { bits: 0 },
            hcounteren: Counteren { bits: 0 },
            mcountinhibit: Counterin { bits: 0 },
            satp: 0,
            vsatp: 0,
            hgatp: 0,
            fcsr: Fcsr { bits: 0 },
            vcsr: Vcsr { bits: 0 },
            vstart: 0,
            vl: 0,
            vtype: Vtype { bits: 0 },
            mcycle: 0,
            minstret: 0,
            minstret_increment: false,
            mhpmcounter: [0; 32],
            mhpmevent: [0; 32],
            pmpaddr_n: [0; 64],
            pmpcfg_n: [0; 64],
            mscratch: 0,
            sscratch: 0,
            vsscratch: 0,
            mepc: 0,
            sepc: 0,
            vsepc: 0,
            mcause: Mcause { bits: 0 },
            scause: Mcause { bits: 0 },
            vscause: Mcause { bits: 0 },
            mtval: 0,
            stval: 0,
            vstval: 0,
            mtval2: 0,
            htval: 0,
            mtinst: 0,
            htinst: 0,
            mtvec: Mtvec { bits: 0 },
            stvec: Mtvec { bits: 0 },
            vstvec: Mtvec { bits: 0 },
            mvendorid: 0,
            marchid: 0,
            mimpid: 0,
            mhartid: 0,
            mconfigptr: 0,
            htimedelta: 0,
            stimecmp: 0,
            vstimecmp: 0,
            mstateen0: Mstateen0 { bits: 0 },
            mstateen1: Mstateen1 { bits: 0 },
            mstateen2: Mstateen2 { bits: 0 },
            mstateen3: Mstateen3 { bits: 0 },
            hstateen0: Hstateen0 { bits: 0 },
            hstateen1: Hstateen1 { bits: 0 },
            hstateen2: Hstateen2 { bits: 0 },
            hstateen3: Hstateen3 { bits: 0 },
            sstateen0: Sstateen0 { bits: 0 },
            sstateen1: Sstateen1 { bits: 0 },
            sstateen2: Sstateen2 { bits: 0 },
            sstateen3: Sstateen3 { bits: 0 },
            miselect: 0,
            siselect: 0,
            vsiselect: 0,
            mcyclecfg: CountSmcntrpmf { bits: 0 },
            minstretcfg: CountSmcntrpmf { bits: 0 },
            tselect: 0,
            tcontrol: TControl { bits: 0 },
            mcontext: MContext { bits: 0 },
            scontext: SContext { bits: 0 },
            triggers: [Trigger::T_disabled {
                value: TDisabled {
                    dmode: false,
                    data: 0,
                    tdata2: 0,
                    textra: TExtra {
                        mhvalue: 0,
                        mhselect: 0,
                        sbytemask: 0,
                        svalue: 0,
                        sselect: 0,
                    },
                },
            }; 8],
            tinfos: [TInfo { bits: 0 }; 8],
            ssp: 0,
            elp: 0,
            platform_pending: 0,
            guest_external: 0,
            seed_entropy: 0,
            vmid: 0,
            mtime: 0,
            mtimecmp: 0,
            jvt: 0,
            mnscratch: 0,
            mnepc: 0,
            mncause: 0,
            mnstatus: 0,
        }
    }

    /// fflags bit: invalid operation.
    pub const FP_NV: u8 = 16;
    /// fflags bit: divide by zero.
    pub const FP_DZ: u8 = 8;
    /// fflags bit: overflow.
    pub const FP_OF: u8 = 4;
    /// fflags bit: underflow (tininess after rounding, and inexact).
    pub const FP_UF: u8 = 2;
    /// fflags bit: inexact.
    pub const FP_NX: u8 = 1;

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    struct FpFmt {
        exp_bits: u32,
        frac_bits: u32,
    }

    const FP_F16: FpFmt = FpFmt {
        exp_bits: 5,
        frac_bits: 10,
    };
    const FP_BF16: FpFmt = FpFmt {
        exp_bits: 8,
        frac_bits: 7,
    };
    const FP_F32: FpFmt = FpFmt {
        exp_bits: 8,
        frac_bits: 23,
    };
    const FP_F64: FpFmt = FpFmt {
        exp_bits: 11,
        frac_bits: 52,
    };

    fn fp_bias(f: FpFmt) -> i32 {
        (1i32.wrapping_shl(f.exp_bits.wrapping_sub(1))).wrapping_sub(1)
    }
    fn fp_prec(f: FpFmt) -> u32 {
        f.frac_bits.wrapping_add(1)
    }
    fn fp_emin(f: FpFmt) -> i32 {
        1i32.wrapping_sub(fp_bias(f))
    }
    fn fp_emax(f: FpFmt) -> i32 {
        fp_bias(f)
    }
    fn fp_sign_bit(f: FpFmt) -> u64 {
        1u64.wrapping_shl(f.exp_bits.wrapping_add(f.frac_bits))
    }
    fn fp_canonical_nan(f: FpFmt) -> u64 {
        (((1u64.wrapping_shl(f.exp_bits)).wrapping_sub(1)).wrapping_shl(f.frac_bits))
            | (1u64.wrapping_shl(f.frac_bits.wrapping_sub(1)))
    }
    fn fp_inf_bits(f: FpFmt, sign: bool) -> u64 {
        let mag = ((1u64.wrapping_shl(f.exp_bits)).wrapping_sub(1)).wrapping_shl(f.frac_bits);
        if sign {
            mag | fp_sign_bit(f)
        } else {
            mag
        }
    }
    fn fp_zero_bits(f: FpFmt, sign: bool) -> u64 {
        if sign {
            fp_sign_bit(f)
        } else {
            0
        }
    }
    fn fp_max_finite_bits(f: FpFmt, sign: bool) -> u64 {
        let mag = fp_inf_bits(f, false).wrapping_sub(1);
        if sign {
            mag | fp_sign_bit(f)
        } else {
            mag
        }
    }

    // kind: 0 zero, 1 finite nonzero, 2 infinity, 3 NaN. For finite,
    // value = sig * 2^exp with the hidden bit included for normals.
    #[derive(Clone, Copy)]
    struct FpUnpacked {
        sign: bool,
        kind: u8,
        snan: bool,
        sig: u64,
        exp: i32,
    }

    fn fp_unpack(f: FpFmt, bits: u64) -> FpUnpacked {
        let sign = bits & fp_sign_bit(f) != 0;
        let exp_mask = (1u64.wrapping_shl(f.exp_bits)).wrapping_sub(1);
        let exp_field = (bits.wrapping_shr(f.frac_bits)) & exp_mask;
        let frac_mask = (1u64.wrapping_shl(f.frac_bits)).wrapping_sub(1);
        let frac = bits & frac_mask;
        if exp_field == exp_mask {
            if frac == 0 {
                FpUnpacked {
                    sign,
                    kind: 2,
                    snan: false,
                    sig: 0,
                    exp: 0,
                }
            } else {
                let quiet = frac & (1u64.wrapping_shl(f.frac_bits.wrapping_sub(1))) != 0;
                FpUnpacked {
                    sign,
                    kind: 3,
                    snan: !quiet,
                    sig: 0,
                    exp: 0,
                }
            }
        } else if exp_field == 0 {
            if frac == 0 {
                FpUnpacked {
                    sign,
                    kind: 0,
                    snan: false,
                    sig: 0,
                    exp: 0,
                }
            } else {
                FpUnpacked {
                    sign,
                    kind: 1,
                    snan: false,
                    sig: frac,
                    exp: fp_emin(f).wrapping_sub(f.frac_bits as i32),
                }
            }
        } else {
            FpUnpacked {
                sign,
                kind: 1,
                snan: false,
                sig: frac | (1u64.wrapping_shl(f.frac_bits)),
                exp: (exp_field as i32)
                    .wrapping_sub(fp_bias(f))
                    .wrapping_sub(f.frac_bits as i32),
            }
        }
    }

    // Fixed-size exact magnitude: little-endian words.
    type FpBig = [u64; 72];

    fn fp_big_from_u128(v: u128) -> FpBig {
        let mut r: FpBig = [0; 72];
        r[0] = v as u64;
        r[1] = v.wrapping_shr(64) as u64;
        r
    }

    fn fp_big_is_zero(a: &FpBig) -> bool {
        let mut i: usize = 0;
        while i < 72 {
            if a[i] != 0 {
                return false;
            }
            i = i.wrapping_add(1);
        }
        true
    }

    fn fp_big_cmp(a: &FpBig, b: &FpBig) -> i32 {
        let mut i: usize = 72;
        while i > 0 {
            i = i.wrapping_sub(1);
            if a[i] != b[i] {
                if a[i] < b[i] {
                    return -1;
                }
                return 1;
            }
        }
        0
    }

    fn fp_big_add(a: &FpBig, b: &FpBig) -> FpBig {
        let mut r: FpBig = [0; 72];
        let mut carry: u128 = 0;
        let mut i: usize = 0;
        while i < 72 {
            let s = (a[i] as u128)
                .wrapping_add(b[i] as u128)
                .wrapping_add(carry);
            r[i] = s as u64;
            carry = s.wrapping_shr(64);
            i = i.wrapping_add(1);
        }
        r
    }

    // Requires a >= b.
    fn fp_big_sub(a: &FpBig, b: &FpBig) -> FpBig {
        let mut r: FpBig = [0; 72];
        let mut borrow: u128 = 0;
        let mut i: usize = 0;
        while i < 72 {
            let d = (a[i] as u128)
                .wrapping_sub(b[i] as u128)
                .wrapping_sub(borrow);
            r[i] = d as u64;
            borrow = if d.wrapping_shr(64) != 0 { 1 } else { 0 };
            i = i.wrapping_add(1);
        }
        r
    }

    fn fp_big_shl(a: &FpBig, k: u32) -> FpBig {
        let mut r: FpBig = [0; 72];
        let word = (k.wrapping_shr(6)) as usize;
        let bit = k & 63;
        let mut i: usize = 72;
        while i > 0 {
            i = i.wrapping_sub(1);
            if i >= word {
                let src = i.wrapping_sub(word);
                let mut v = a[src].wrapping_shl(bit);
                if bit != 0 && src > 0 {
                    v |= a[src.wrapping_sub(1)].wrapping_shr(64u32.wrapping_sub(bit));
                }
                r[i] = v;
            }
        }
        r
    }

    fn fp_big_bit_len(a: &FpBig) -> u32 {
        let mut i: usize = 72;
        while i > 0 {
            i = i.wrapping_sub(1);
            if a[i] != 0 {
                return (i as u32)
                    .wrapping_mul(64)
                    .wrapping_add(64u32.wrapping_sub(a[i].leading_zeros()));
            }
        }
        0
    }

    fn fp_big_bit(a: &FpBig, i: u32) -> bool {
        let word = (i.wrapping_shr(6)) as usize;
        if word >= 72 {
            return false;
        }
        a[word].wrapping_shr(i & 63) & 1 != 0
    }

    // Any set bit with index < n.
    fn fp_big_any_below(a: &FpBig, n: u32) -> bool {
        let word = (n.wrapping_shr(6)) as usize;
        let mut i: usize = 0;
        while i < word && i < 72 {
            if a[i] != 0 {
                return true;
            }
            i = i.wrapping_add(1);
        }
        if word < 72 {
            let bit = n & 63;
            if bit != 0 {
                let mask = (1u64.wrapping_shl(bit)).wrapping_sub(1);
                if a[word] & mask != 0 {
                    return true;
                }
            }
        }
        false
    }

    // Low 128 bits of a >> d.
    fn fp_big_shr_u128(a: &FpBig, d: u32) -> u128 {
        let word = (d.wrapping_shr(6)) as usize;
        let bit = d & 63;
        let mut lo: u64 = 0;
        let mut hi: u64 = 0;
        if word < 72 {
            lo = a[word].wrapping_shr(bit);
            if bit != 0 && word.wrapping_add(1) < 72 {
                lo |= a[word.wrapping_add(1)].wrapping_shl(64u32.wrapping_sub(bit));
            }
        }
        if word.wrapping_add(1) < 72 {
            hi = a[word.wrapping_add(1)].wrapping_shr(bit);
            if bit != 0 && word.wrapping_add(2) < 72 {
                hi |= a[word.wrapping_add(2)].wrapping_shl(64u32.wrapping_sub(bit));
            }
        }
        (lo as u128) | ((hi as u128).wrapping_shl(64))
    }

    fn fp_u128_bit_len(v: u128) -> u32 {
        if v == 0 {
            0
        } else {
            128u32.wrapping_sub(v.leading_zeros())
        }
    }

    // Discarded-fraction class: 0 exact, 1 below half ulp, 2 exactly
    // half, 3 above half. `inexact` is class != 0.
    fn fp_round_inc(rm: u8, sign: bool, kept_odd: bool, class: u8) -> bool {
        if rm == 1 {
            false // RTZ
        } else if rm == 2 {
            sign && class != 0 // RDN
        } else if rm == 3 {
            !sign && class != 0 // RUP
        } else if rm == 4 {
            class >= 2 // RMM
        } else if rm == 6 {
            !kept_odd && class != 0 // ROD (softfloat_round_odd / JAM)
        } else {
            class == 3 || (class == 2 && kept_odd) // RNE (and fallback)
        }
    }

    // Tininess after rounding: would the exact magnitude, rounded to
    // destination precision with unbounded exponent range, still be
    // below 2^emin?
    fn fp_is_tiny(f: FpFmt, rm: u8, sign: bool, sig: &FpBig, exp: i32, sticky: bool) -> bool {
        let prec = fp_prec(f);
        let bit_len = fp_big_bit_len(sig) as i32;
        let e_val = exp.wrapping_add(bit_len).wrapping_sub(1);
        if e_val < fp_emin(f).wrapping_sub(1) {
            return true;
        }
        if e_val >= fp_emin(f) {
            return false;
        }
        // e_val == emin - 1: not tiny only if unbounded-precision
        // rounding carries up to exactly 2^emin.
        let d = bit_len.wrapping_sub(prec as i32);
        let kept: u128;
        let class: u8;
        if d > 0 {
            kept = fp_big_shr_u128(sig, d as u32);
            let half_bit = fp_big_bit(sig, (d as u32).wrapping_sub(1));
            let below = fp_big_any_below(sig, (d as u32).wrapping_sub(1));
            class = if !half_bit && !below && !sticky {
                0
            } else if half_bit && (below || sticky) {
                3
            } else if half_bit {
                2
            } else {
                1
            };
        } else {
            kept = fp_big_shr_u128(sig, 0).wrapping_shl(d.wrapping_neg() as u32);
            class = if sticky { 1 } else { 0 };
        }
        let all_ones = kept == (1u128.wrapping_shl(prec)).wrapping_sub(1);
        !(all_ones && fp_round_inc(rm, sign, true, class))
    }

    // Round the exact magnitude sig * 2^exp (plus a sticky epsilon in
    // [0, 2^exp) when `sticky`, from div/sqrt remainders; those paths
    // guarantee sig has >= 62 bits so the epsilon is far below half an
    // ulp of the kept field) once into format `f`.
    fn fp_round_pack(f: FpFmt, rm: u8, sign: bool, sig: &FpBig, exp: i32, sticky: bool) -> (u8, u64) {
        if fp_big_is_zero(sig) {
            return (0, fp_zero_bits(f, sign));
        }
        let prec = fp_prec(f);
        let bit_len = fp_big_bit_len(sig) as i32;
        // Value lies in [2^e_val, 2^(e_val+1)).
        let e_val = exp.wrapping_add(bit_len).wrapping_sub(1);
        // Ulp exponent of the rounded result: full precision for
        // normals, fixed subnormal ulp below emin.
        let mut ulp_exp = e_val.wrapping_sub(prec as i32).wrapping_add(1);
        let sub_ulp_exp = fp_emin(f).wrapping_sub(prec as i32).wrapping_add(1);
        if ulp_exp < sub_ulp_exp {
            ulp_exp = sub_ulp_exp;
        }
        let d = ulp_exp.wrapping_sub(exp); // bits discarded from sig
        let mut kept: u128;
        let class: u8;
        if d > 0 {
            kept = fp_big_shr_u128(sig, d as u32);
            let half_bit = fp_big_bit(sig, (d as u32).wrapping_sub(1));
            let below = fp_big_any_below(sig, (d as u32).wrapping_sub(1));
            if !half_bit && !below && !sticky {
                class = 0;
            } else if half_bit && (below || sticky) {
                class = 3;
            } else if half_bit {
                class = 2;
            } else {
                class = 1;
            }
        } else {
            // Exact widening: sig fits in prec bits here.
            kept = fp_big_shr_u128(sig, 0).wrapping_shl(d.wrapping_neg() as u32);
            class = if sticky { 1 } else { 0 };
        }
        let inexact = class != 0;
        if fp_round_inc(rm, sign, kept & 1 != 0, class) {
            kept = kept.wrapping_add(1);
        }
        if kept == 0 {
            let flags = if inexact { FP_UF | FP_NX } else { 0 };
            return (flags, fp_zero_bits(f, sign));
        }
        let e_res = ulp_exp
            .wrapping_add(fp_u128_bit_len(kept) as i32)
            .wrapping_sub(1);
        if e_res > fp_emax(f) {
            let to_inf = if rm == 1 || rm == 6 {
                false
            } else if rm == 2 {
                sign
            } else if rm == 3 {
                !sign
            } else {
                true // RNE / RMM
            };
            let bits = if to_inf {
                fp_inf_bits(f, sign)
            } else {
                fp_max_finite_bits(f, sign)
            };
            return (FP_OF | FP_NX, bits);
        }
        let mut flags: u8 = 0;
        if inexact {
            flags |= FP_NX;
            if fp_is_tiny(f, rm, sign, sig, exp, sticky) {
                flags |= FP_UF;
            }
        }
        let frac_mask = (1u128.wrapping_shl(f.frac_bits)).wrapping_sub(1);
        let frac = (kept & frac_mask) as u64;
        let bits = if e_res >= fp_emin(f) {
            let biased = e_res.wrapping_add(fp_bias(f)) as u64;
            (biased.wrapping_shl(f.frac_bits)) | frac
        } else {
            frac
        };
        let bits = if sign { bits | fp_sign_bit(f) } else { bits };
        (flags, bits)
    }

    fn fp_nan_flags(a: &FpUnpacked, b: &FpUnpacked) -> u8 {
        if a.snan || b.snan {
            FP_NV
        } else {
            0
        }
    }

    fn fp_addsub(f: FpFmt, rm: u8, a_bits: u64, b_bits: u64, negate_b: bool) -> (u8, u64) {
        let ua = fp_unpack(f, a_bits);
        let mut ub = fp_unpack(f, b_bits);
        if negate_b {
            ub.sign = !ub.sign;
        }
        if ua.kind == 3 || ub.kind == 3 {
            return (fp_nan_flags(&ua, &ub), fp_canonical_nan(f));
        }
        if ua.kind == 2 || ub.kind == 2 {
            if ua.kind == 2 && ub.kind == 2 && ua.sign != ub.sign {
                return (FP_NV, fp_canonical_nan(f));
            }
            let sign = if ua.kind == 2 { ua.sign } else { ub.sign };
            return (0, fp_inf_bits(f, sign));
        }
        if ua.kind == 0 && ub.kind == 0 {
            let sign = if ua.sign == ub.sign {
                ua.sign
            } else {
                rm == 2 // opposite-signed zeros: -0 only under RDN
            };
            return (0, fp_zero_bits(f, sign));
        }
        let base_exp = if ua.exp < ub.exp { ua.exp } else { ub.exp };
        // A zero operand has sig 0; its exp field is 0, which only
        // widens the alignment, never narrows it.
        let mag_a = fp_big_shl(
            &fp_big_from_u128(ua.sig as u128),
            ua.exp.wrapping_sub(base_exp) as u32,
        );
        let mag_b = fp_big_shl(
            &fp_big_from_u128(ub.sig as u128),
            ub.exp.wrapping_sub(base_exp) as u32,
        );
        if ua.sign == ub.sign {
            let sum = fp_big_add(&mag_a, &mag_b);
            fp_round_pack(f, rm, ua.sign, &sum, base_exp, false)
        } else {
            let cmp = fp_big_cmp(&mag_a, &mag_b);
            if cmp == 0 {
                // Exact cancellation: +0, except -0 under RDN.
                (0, fp_zero_bits(f, rm == 2))
            } else if cmp > 0 {
                let diff = fp_big_sub(&mag_a, &mag_b);
                fp_round_pack(f, rm, ua.sign, &diff, base_exp, false)
            } else {
                let diff = fp_big_sub(&mag_b, &mag_a);
                fp_round_pack(f, rm, ub.sign, &diff, base_exp, false)
            }
        }
    }

    fn fp_mul(f: FpFmt, rm: u8, a_bits: u64, b_bits: u64) -> (u8, u64) {
        let ua = fp_unpack(f, a_bits);
        let ub = fp_unpack(f, b_bits);
        if ua.kind == 3 || ub.kind == 3 {
            return (fp_nan_flags(&ua, &ub), fp_canonical_nan(f));
        }
        let sign = ua.sign != ub.sign;
        if ua.kind == 2 || ub.kind == 2 {
            if ua.kind == 0 || ub.kind == 0 {
                return (FP_NV, fp_canonical_nan(f));
            }
            return (0, fp_inf_bits(f, sign));
        }
        if ua.kind == 0 || ub.kind == 0 {
            return (0, fp_zero_bits(f, sign));
        }
        let prod = (ua.sig as u128).wrapping_mul(ub.sig as u128);
        let exp = ua.exp.wrapping_add(ub.exp);
        fp_round_pack(f, rm, sign, &fp_big_from_u128(prod), exp, false)
    }

    fn fp_div(f: FpFmt, rm: u8, a_bits: u64, b_bits: u64) -> (u8, u64) {
        let ua = fp_unpack(f, a_bits);
        let ub = fp_unpack(f, b_bits);
        if ua.kind == 3 || ub.kind == 3 {
            return (fp_nan_flags(&ua, &ub), fp_canonical_nan(f));
        }
        let sign = ua.sign != ub.sign;
        if ua.kind == 2 && ub.kind == 2 {
            return (FP_NV, fp_canonical_nan(f));
        }
        if ua.kind == 0 && ub.kind == 0 {
            return (FP_NV, fp_canonical_nan(f));
        }
        if ua.kind == 2 {
            return (0, fp_inf_bits(f, sign));
        }
        if ub.kind == 2 {
            return (0, fp_zero_bits(f, sign));
        }
        if ub.kind == 0 {
            return (FP_DZ, fp_inf_bits(f, sign));
        }
        if ua.kind == 0 {
            return (0, fp_zero_bits(f, sign));
        }
        // Normalize both significands to 53 bits, then take a 70-bit
        // floor quotient; the remainder is the sticky bit.
        let a_shift = 53u32.wrapping_sub(64u32.wrapping_sub(ua.sig.leading_zeros()));
        let b_shift = 53u32.wrapping_sub(64u32.wrapping_sub(ub.sig.leading_zeros()));
        let a_norm = ua.sig.wrapping_shl(a_shift);
        let b_norm = ub.sig.wrapping_shl(b_shift);
        let numer = (a_norm as u128).wrapping_shl(70);
        let quot = numer.wrapping_div(b_norm as u128);
        let rem = numer.wrapping_rem(b_norm as u128);
        let exp = ua
            .exp
            .wrapping_sub(a_shift as i32)
            .wrapping_sub(ub.exp.wrapping_sub(b_shift as i32))
            .wrapping_sub(70);
        fp_round_pack(f, rm, sign, &fp_big_from_u128(quot), exp, rem != 0)
    }

    fn fp_muladd(f: FpFmt, rm: u8, a_bits: u64, b_bits: u64, c_bits: u64) -> (u8, u64) {
        let ua = fp_unpack(f, a_bits);
        let ub = fp_unpack(f, b_bits);
        let uc = fp_unpack(f, c_bits);
        let prod_sign = ua.sign != ub.sign;
        let prod_inf = (ua.kind == 2 || ub.kind == 2) && ua.kind != 0 && ub.kind != 0;
        let prod_invalid = (ua.kind == 2 && ub.kind == 0) || (ub.kind == 2 && ua.kind == 0);
        if ua.kind == 3 || ub.kind == 3 || uc.kind == 3 {
            let mut flags: u8 = 0;
            if ua.snan || ub.snan || uc.snan || prod_invalid {
                flags = FP_NV;
            }
            return (flags, fp_canonical_nan(f));
        }
        if prod_invalid {
            return (FP_NV, fp_canonical_nan(f));
        }
        if prod_inf {
            if uc.kind == 2 && uc.sign != prod_sign {
                return (FP_NV, fp_canonical_nan(f));
            }
            return (0, fp_inf_bits(f, prod_sign));
        }
        if uc.kind == 2 {
            return (0, fp_inf_bits(f, uc.sign));
        }
        // Exact product (zero when either factor is zero) plus addend.
        let prod = (ua.sig as u128).wrapping_mul(ub.sig as u128);
        let prod_exp = ua.exp.wrapping_add(ub.exp);
        if prod == 0 && uc.kind == 0 {
            let sign = if prod_sign == uc.sign {
                prod_sign
            } else {
                rm == 2
            };
            return (0, fp_zero_bits(f, sign));
        }
        // When the product is zero its exp is meaningless; likewise a
        // zero addend. Pin the dead side's exp to the live side's so
        // alignment shifts stay in range (its magnitude is 0 anyway).
        let p_exp = if prod == 0 { uc.exp } else { prod_exp };
        let c_exp = if uc.kind == 0 { prod_exp } else { uc.exp };
        let base_exp = if p_exp < c_exp { p_exp } else { c_exp };
        let mag_p = fp_big_shl(&fp_big_from_u128(prod), p_exp.wrapping_sub(base_exp) as u32);
        let mag_c = fp_big_shl(
            &fp_big_from_u128(uc.sig as u128),
            c_exp.wrapping_sub(base_exp) as u32,
        );
        if prod_sign == uc.sign {
            let sum = fp_big_add(&mag_p, &mag_c);
            fp_round_pack(f, rm, prod_sign, &sum, base_exp, false)
        } else {
            let cmp = fp_big_cmp(&mag_p, &mag_c);
            if cmp == 0 {
                (0, fp_zero_bits(f, rm == 2))
            } else if cmp > 0 {
                let diff = fp_big_sub(&mag_p, &mag_c);
                fp_round_pack(f, rm, prod_sign, &diff, base_exp, false)
            } else {
                let diff = fp_big_sub(&mag_c, &mag_p);
                fp_round_pack(f, rm, uc.sign, &diff, base_exp, false)
            }
        }
    }

    fn fp_isqrt_u128(n: u128) -> u128 {
        let mut root: u128 = 0;
        let mut rem = n;
        let mut bit: u128 = 1u128.wrapping_shl(126);
        while bit != 0 {
            let trial = root.wrapping_add(bit);
            if rem >= trial {
                rem = rem.wrapping_sub(trial);
                root = root.wrapping_shr(1).wrapping_add(bit);
            } else {
                root = root.wrapping_shr(1);
            }
            bit = bit.wrapping_shr(2);
        }
        root
    }

    fn fp_sqrt(f: FpFmt, rm: u8, a_bits: u64) -> (u8, u64) {
        let ua = fp_unpack(f, a_bits);
        if ua.kind == 3 {
            let flags = if ua.snan { FP_NV } else { 0 };
            return (flags, fp_canonical_nan(f));
        }
        if ua.kind == 2 {
            if ua.sign {
                return (FP_NV, fp_canonical_nan(f));
            }
            return (0, fp_inf_bits(f, false));
        }
        if ua.kind == 0 {
            return (0, fp_zero_bits(f, ua.sign));
        }
        if ua.sign {
            return (FP_NV, fp_canonical_nan(f));
        }
        // Normalize significand to 53 bits and make the exponent even,
        // then take an integer sqrt scaled by 2^72 (>= 62 root bits);
        // the remainder is the sticky bit.
        let shift = 53u32.wrapping_sub(64u32.wrapping_sub(ua.sig.leading_zeros()));
        let mut sig = ua.sig.wrapping_shl(shift);
        let mut exp = ua.exp.wrapping_sub(shift as i32);
        if exp & 1 != 0 {
            sig = sig.wrapping_shl(1);
            exp = exp.wrapping_sub(1);
        }
        let scaled = (sig as u128).wrapping_shl(72);
        let root = fp_isqrt_u128(scaled);
        let rem = scaled.wrapping_sub(root.wrapping_mul(root));
        let root_exp = exp.wrapping_shr(1).wrapping_sub(36);
        fp_round_pack(f, rm, false, &fp_big_from_u128(root), root_exp, rem != 0)
    }

    fn fp_to_fp(src: FpFmt, dst: FpFmt, rm: u8, a_bits: u64) -> (u8, u64) {
        let ua = fp_unpack(src, a_bits);
        if ua.kind == 3 {
            let flags = if ua.snan { FP_NV } else { 0 };
            return (flags, fp_canonical_nan(dst));
        }
        if ua.kind == 2 {
            return (0, fp_inf_bits(dst, ua.sign));
        }
        if ua.kind == 0 {
            return (0, fp_zero_bits(dst, ua.sign));
        }
        fp_round_pack(
            dst,
            rm,
            ua.sign,
            &fp_big_from_u128(ua.sig as u128),
            ua.exp,
            false,
        )
    }

    fn fp_int_mask(width: u32) -> u64 {
        if width >= 64 {
            0xffff_ffff_ffff_ffff // u64::MAX; cl_pure rejects const paths
        } else {
            (1u64.wrapping_shl(width)).wrapping_sub(1)
        }
    }

    fn fp_int_to_fp(f: FpFmt, rm: u8, bits: u64, signed: bool, width: u32) -> (u8, u64) {
        let mask = fp_int_mask(width);
        let v = bits & mask;
        let mut sign = false;
        let mut mag = v;
        if signed && v.wrapping_shr(width.wrapping_sub(1)) & 1 != 0 {
            sign = true;
            mag = 0u64.wrapping_sub(v) & mask;
        }
        if mag == 0 {
            return (0, fp_zero_bits(f, false));
        }
        fp_round_pack(f, rm, sign, &fp_big_from_u128(mag as u128), 0, false)
    }

    // Discard d > 0 low bits of sig: (kept, class, inexact).
    fn fp_discard_u64(sig: u64, d: i32) -> (u64, u8, bool) {
        if d >= 65 {
            // Half-ulp bit sits above the whole significand.
            if sig == 0 {
                (0, 0, false)
            } else {
                (0, 1, true)
            }
        } else if d == 64 {
            // wrapping_shr would mask the shift count; spell it out.
            let half_bit = sig.wrapping_shr(63) & 1 != 0;
            let below = sig & ((1u64.wrapping_shl(63)).wrapping_sub(1)) != 0;
            let class = if !half_bit && !below {
                0
            } else if half_bit && below {
                3
            } else if half_bit {
                2
            } else {
                1
            };
            (0, class, class != 0)
        } else {
            let kept = sig.wrapping_shr(d as u32);
            let half_bit = sig.wrapping_shr((d as u32).wrapping_sub(1)) & 1 != 0;
            let below_mask = (1u64.wrapping_shl((d as u32).wrapping_sub(1))).wrapping_sub(1);
            let below = sig & below_mask != 0;
            let class = if !half_bit && !below {
                0
            } else if half_bit && below {
                3
            } else if half_bit {
                2
            } else {
                1
            };
            (kept, class, class != 0)
        }
    }

    fn fp_to_int(f: FpFmt, rm: u8, a_bits: u64, signed: bool, width: u32) -> (u8, u64) {
        let ua = fp_unpack(f, a_bits);
        let mask = fp_int_mask(width);
        let pos_sat = if signed {
            (1u64.wrapping_shl(width.wrapping_sub(1))).wrapping_sub(1)
        } else {
            mask
        };
        let neg_sat = if signed {
            1u64.wrapping_shl(width.wrapping_sub(1))
        } else {
            0
        };
        if ua.kind == 3 {
            return (FP_NV, pos_sat);
        }
        if ua.kind == 2 {
            return (FP_NV, if ua.sign { neg_sat } else { pos_sat });
        }
        if ua.kind == 0 {
            return (0, 0);
        }
        // Round to an integer magnitude first (exact=true: NX on any
        // discarded fraction), then range-check the rounded result.
        let mut mag: u128;
        let inexact: bool;
        if ua.exp >= 0 {
            if ua.exp > 70 {
                mag = 0xffff_ffff_ffff_ffff_ffff_ffff_ffff_ffff; // u128::MAX
            } else {
                mag = (ua.sig as u128).wrapping_shl(ua.exp as u32);
            }
            inexact = false;
        } else {
            let (kept, class, inex) = fp_discard_u64(ua.sig, ua.exp.wrapping_neg());
            mag = kept as u128;
            if fp_round_inc(rm, ua.sign, kept & 1 != 0, class) {
                mag = mag.wrapping_add(1);
            }
            inexact = inex;
        }
        let limit: u128 = if signed {
            if ua.sign {
                1u128.wrapping_shl(width.wrapping_sub(1))
            } else {
                (1u128.wrapping_shl(width.wrapping_sub(1))).wrapping_sub(1)
            }
        } else if ua.sign {
            0
        } else {
            (1u128.wrapping_shl(width)).wrapping_sub(1)
        };
        if mag > limit {
            return (FP_NV, if ua.sign { neg_sat } else { pos_sat });
        }
        let bits = if ua.sign {
            0u64.wrapping_sub(mag as u64) & mask
        } else {
            mag as u64 & mask
        };
        let flags = if inexact { FP_NX } else { 0 };
        (flags, bits)
    }

    // kind: 0 lt, 1 le, 2 eq. Signaling forms (quiet=false) raise NV
    // on any NaN; quiet forms and eq only on a signaling NaN.
    fn fp_cmp(f: FpFmt, a_bits: u64, b_bits: u64, kind: u8, quiet: bool) -> (u8, bool) {
        let ua = fp_unpack(f, a_bits);
        let ub = fp_unpack(f, b_bits);
        if ua.kind == 3 || ub.kind == 3 {
            let flags = if !quiet || ua.snan || ub.snan {
                FP_NV
            } else {
                0
            };
            return (flags, false);
        }
        let mag_mask = fp_sign_bit(f).wrapping_sub(1);
        let mag_a = a_bits & mag_mask;
        let mag_b = b_bits & mag_mask;
        let ord: i32 = if mag_a == 0 && mag_b == 0 {
            0
        } else if ua.sign != ub.sign {
            if ua.sign {
                -1
            } else {
                1
            }
        } else if mag_a == mag_b {
            0
        } else if (mag_a < mag_b) != ua.sign {
            -1
        } else {
            1
        };
        let result = if kind == 0 {
            ord < 0
        } else if kind == 1 {
            ord <= 0
        } else {
            ord == 0
        };
        (0, result)
    }

    fn fp_round_to_int(f: FpFmt, rm: u8, a_bits: u64, exact: bool) -> (u8, u64) {
        let ua = fp_unpack(f, a_bits);
        if ua.kind == 3 {
            let flags = if ua.snan { FP_NV } else { 0 };
            return (flags, fp_canonical_nan(f));
        }
        if ua.kind != 1 {
            return (
                0,
                a_bits & fp_int_mask(f.exp_bits.wrapping_add(f.frac_bits).wrapping_add(1)),
            );
        }
        if ua.exp >= 0 {
            // Already an integer value.
            return (0, a_bits);
        }
        let (kept, class, inexact) = fp_discard_u64(ua.sig, ua.exp.wrapping_neg());
        let mut mag = kept;
        if fp_round_inc(rm, ua.sign, kept & 1 != 0, class) {
            mag = mag.wrapping_add(1);
        }
        let flags = if exact && inexact { FP_NX } else { 0 };
        if mag == 0 {
            return (flags, fp_zero_bits(f, ua.sign));
        }
        // mag <= 2^prec here, so this pack is exact and cannot raise
        // OF/UF/NX of its own.
        let (_, bits) = fp_round_pack(f, 0, ua.sign, &fp_big_from_u128(mag as u128), 0, false);
        (flags, bits)
    }
    // ---- 67 public wrappers, one per Sail val ----

    pub fn riscv_f16_add(rm: u8, a: u16, b: u16) -> (u8, u16) {
        let (flags, bits) = fp_addsub(FP_F16, rm, a as u64, b as u64, false);
        (flags, bits as u16)
    }

    pub fn riscv_f16_sub(rm: u8, a: u16, b: u16) -> (u8, u16) {
        let (flags, bits) = fp_addsub(FP_F16, rm, a as u64, b as u64, true);
        (flags, bits as u16)
    }

    pub fn riscv_f16_mul(rm: u8, a: u16, b: u16) -> (u8, u16) {
        let (flags, bits) = fp_mul(FP_F16, rm, a as u64, b as u64);
        (flags, bits as u16)
    }

    pub fn riscv_f16_div(rm: u8, a: u16, b: u16) -> (u8, u16) {
        let (flags, bits) = fp_div(FP_F16, rm, a as u64, b as u64);
        (flags, bits as u16)
    }

    pub fn riscv_f32_add(rm: u8, a: u32, b: u32) -> (u8, u32) {
        let (flags, bits) = fp_addsub(FP_F32, rm, a as u64, b as u64, false);
        (flags, bits as u32)
    }

    pub fn riscv_f32_sub(rm: u8, a: u32, b: u32) -> (u8, u32) {
        let (flags, bits) = fp_addsub(FP_F32, rm, a as u64, b as u64, true);
        (flags, bits as u32)
    }

    pub fn riscv_f32_mul(rm: u8, a: u32, b: u32) -> (u8, u32) {
        let (flags, bits) = fp_mul(FP_F32, rm, a as u64, b as u64);
        (flags, bits as u32)
    }

    pub fn riscv_f32_div(rm: u8, a: u32, b: u32) -> (u8, u32) {
        let (flags, bits) = fp_div(FP_F32, rm, a as u64, b as u64);
        (flags, bits as u32)
    }

    pub fn riscv_f64_add(rm: u8, a: u64, b: u64) -> (u8, u64) {
        let (flags, bits) = fp_addsub(FP_F64, rm, a as u64, b as u64, false);
        (flags, bits as u64)
    }

    pub fn riscv_f64_sub(rm: u8, a: u64, b: u64) -> (u8, u64) {
        let (flags, bits) = fp_addsub(FP_F64, rm, a as u64, b as u64, true);
        (flags, bits as u64)
    }

    pub fn riscv_f64_mul(rm: u8, a: u64, b: u64) -> (u8, u64) {
        let (flags, bits) = fp_mul(FP_F64, rm, a as u64, b as u64);
        (flags, bits as u64)
    }

    pub fn riscv_f64_div(rm: u8, a: u64, b: u64) -> (u8, u64) {
        let (flags, bits) = fp_div(FP_F64, rm, a as u64, b as u64);
        (flags, bits as u64)
    }

    pub fn riscv_f16_mul_add(rm: u8, a: u16, b: u16, c: u16) -> (u8, u16) {
        let (flags, bits) = fp_muladd(FP_F16, rm, a as u64, b as u64, c as u64);
        (flags, bits as u16)
    }

    pub fn riscv_f32_mul_add(rm: u8, a: u32, b: u32, c: u32) -> (u8, u32) {
        let (flags, bits) = fp_muladd(FP_F32, rm, a as u64, b as u64, c as u64);
        (flags, bits as u32)
    }

    pub fn riscv_f64_mul_add(rm: u8, a: u64, b: u64, c: u64) -> (u8, u64) {
        let (flags, bits) = fp_muladd(FP_F64, rm, a as u64, b as u64, c as u64);
        (flags, bits as u64)
    }

    pub fn riscv_f16_sqrt(rm: u8, a: u16) -> (u8, u16) {
        let (flags, bits) = fp_sqrt(FP_F16, rm, a as u64);
        (flags, bits as u16)
    }

    pub fn riscv_f32_sqrt(rm: u8, a: u32) -> (u8, u32) {
        let (flags, bits) = fp_sqrt(FP_F32, rm, a as u64);
        (flags, bits as u32)
    }

    pub fn riscv_f64_sqrt(rm: u8, a: u64) -> (u8, u64) {
        let (flags, bits) = fp_sqrt(FP_F64, rm, a as u64);
        (flags, bits as u64)
    }

    pub fn riscv_f16_to_i32(rm: u8, a: u16) -> (u8, u32) {
        let (flags, bits) = fp_to_int(FP_F16, rm, a as u64, true, 32);
        (flags, bits as u32)
    }

    pub fn riscv_i32_to_f16(rm: u8, a: u32) -> (u8, u16) {
        let (flags, bits) = fp_int_to_fp(FP_F16, rm, a as u64, true, 32);
        (flags, bits as u16)
    }

    pub fn riscv_f16_to_ui32(rm: u8, a: u16) -> (u8, u32) {
        let (flags, bits) = fp_to_int(FP_F16, rm, a as u64, false, 32);
        (flags, bits as u32)
    }

    pub fn riscv_ui32_to_f16(rm: u8, a: u32) -> (u8, u16) {
        let (flags, bits) = fp_int_to_fp(FP_F16, rm, a as u64, false, 32);
        (flags, bits as u16)
    }

    pub fn riscv_f16_to_i64(rm: u8, a: u16) -> (u8, u64) {
        let (flags, bits) = fp_to_int(FP_F16, rm, a as u64, true, 64);
        (flags, bits as u64)
    }

    pub fn riscv_i64_to_f16(rm: u8, a: u64) -> (u8, u16) {
        let (flags, bits) = fp_int_to_fp(FP_F16, rm, a as u64, true, 64);
        (flags, bits as u16)
    }

    pub fn riscv_f16_to_ui64(rm: u8, a: u16) -> (u8, u64) {
        let (flags, bits) = fp_to_int(FP_F16, rm, a as u64, false, 64);
        (flags, bits as u64)
    }

    pub fn riscv_ui64_to_f16(rm: u8, a: u64) -> (u8, u16) {
        let (flags, bits) = fp_int_to_fp(FP_F16, rm, a as u64, false, 64);
        (flags, bits as u16)
    }

    pub fn riscv_f32_to_i32(rm: u8, a: u32) -> (u8, u32) {
        let (flags, bits) = fp_to_int(FP_F32, rm, a as u64, true, 32);
        (flags, bits as u32)
    }

    pub fn riscv_i32_to_f32(rm: u8, a: u32) -> (u8, u32) {
        let (flags, bits) = fp_int_to_fp(FP_F32, rm, a as u64, true, 32);
        (flags, bits as u32)
    }

    pub fn riscv_f32_to_ui32(rm: u8, a: u32) -> (u8, u32) {
        let (flags, bits) = fp_to_int(FP_F32, rm, a as u64, false, 32);
        (flags, bits as u32)
    }

    pub fn riscv_ui32_to_f32(rm: u8, a: u32) -> (u8, u32) {
        let (flags, bits) = fp_int_to_fp(FP_F32, rm, a as u64, false, 32);
        (flags, bits as u32)
    }

    pub fn riscv_f32_to_i64(rm: u8, a: u32) -> (u8, u64) {
        let (flags, bits) = fp_to_int(FP_F32, rm, a as u64, true, 64);
        (flags, bits as u64)
    }

    pub fn riscv_i64_to_f32(rm: u8, a: u64) -> (u8, u32) {
        let (flags, bits) = fp_int_to_fp(FP_F32, rm, a as u64, true, 64);
        (flags, bits as u32)
    }

    pub fn riscv_f32_to_ui64(rm: u8, a: u32) -> (u8, u64) {
        let (flags, bits) = fp_to_int(FP_F32, rm, a as u64, false, 64);
        (flags, bits as u64)
    }

    pub fn riscv_ui64_to_f32(rm: u8, a: u64) -> (u8, u32) {
        let (flags, bits) = fp_int_to_fp(FP_F32, rm, a as u64, false, 64);
        (flags, bits as u32)
    }

    pub fn riscv_f64_to_i32(rm: u8, a: u64) -> (u8, u32) {
        let (flags, bits) = fp_to_int(FP_F64, rm, a as u64, true, 32);
        (flags, bits as u32)
    }

    pub fn riscv_i32_to_f64(rm: u8, a: u32) -> (u8, u64) {
        let (flags, bits) = fp_int_to_fp(FP_F64, rm, a as u64, true, 32);
        (flags, bits as u64)
    }

    pub fn riscv_f64_to_ui32(rm: u8, a: u64) -> (u8, u32) {
        let (flags, bits) = fp_to_int(FP_F64, rm, a as u64, false, 32);
        (flags, bits as u32)
    }

    pub fn riscv_ui32_to_f64(rm: u8, a: u32) -> (u8, u64) {
        let (flags, bits) = fp_int_to_fp(FP_F64, rm, a as u64, false, 32);
        (flags, bits as u64)
    }

    pub fn riscv_f64_to_i64(rm: u8, a: u64) -> (u8, u64) {
        let (flags, bits) = fp_to_int(FP_F64, rm, a as u64, true, 64);
        (flags, bits as u64)
    }

    pub fn riscv_i64_to_f64(rm: u8, a: u64) -> (u8, u64) {
        let (flags, bits) = fp_int_to_fp(FP_F64, rm, a as u64, true, 64);
        (flags, bits as u64)
    }

    pub fn riscv_f64_to_ui64(rm: u8, a: u64) -> (u8, u64) {
        let (flags, bits) = fp_to_int(FP_F64, rm, a as u64, false, 64);
        (flags, bits as u64)
    }

    pub fn riscv_ui64_to_f64(rm: u8, a: u64) -> (u8, u64) {
        let (flags, bits) = fp_int_to_fp(FP_F64, rm, a as u64, false, 64);
        (flags, bits as u64)
    }

    pub fn riscv_f16_to_f32(rm: u8, a: u16) -> (u8, u32) {
        let (flags, bits) = fp_to_fp(FP_F16, FP_F32, rm, a as u64);
        (flags, bits as u32)
    }

    pub fn riscv_f16_to_f64(rm: u8, a: u16) -> (u8, u64) {
        let (flags, bits) = fp_to_fp(FP_F16, FP_F64, rm, a as u64);
        (flags, bits as u64)
    }

    pub fn riscv_f32_to_f64(rm: u8, a: u32) -> (u8, u64) {
        let (flags, bits) = fp_to_fp(FP_F32, FP_F64, rm, a as u64);
        (flags, bits as u64)
    }

    pub fn riscv_f32_to_f16(rm: u8, a: u32) -> (u8, u16) {
        let (flags, bits) = fp_to_fp(FP_F32, FP_F16, rm, a as u64);
        (flags, bits as u16)
    }

    pub fn riscv_f64_to_f16(rm: u8, a: u64) -> (u8, u16) {
        let (flags, bits) = fp_to_fp(FP_F64, FP_F16, rm, a as u64);
        (flags, bits as u16)
    }

    pub fn riscv_f64_to_f32(rm: u8, a: u64) -> (u8, u32) {
        let (flags, bits) = fp_to_fp(FP_F64, FP_F32, rm, a as u64);
        (flags, bits as u32)
    }

    pub fn riscv_f32_to_bf16(rm: u8, a: u32) -> (u8, u16) {
        let (flags, bits) = fp_to_fp(FP_F32, FP_BF16, rm, a as u64);
        (flags, bits as u16)
    }

    pub fn riscv_f16_lt(a: u16, b: u16) -> (u8, bool) {
        fp_cmp(FP_F16, a as u64, b as u64, 0, false)
    }

    pub fn riscv_f16_lt_quiet(a: u16, b: u16) -> (u8, bool) {
        fp_cmp(FP_F16, a as u64, b as u64, 0, true)
    }

    pub fn riscv_f16_le(a: u16, b: u16) -> (u8, bool) {
        fp_cmp(FP_F16, a as u64, b as u64, 1, false)
    }

    pub fn riscv_f16_le_quiet(a: u16, b: u16) -> (u8, bool) {
        fp_cmp(FP_F16, a as u64, b as u64, 1, true)
    }

    pub fn riscv_f16_eq(a: u16, b: u16) -> (u8, bool) {
        fp_cmp(FP_F16, a as u64, b as u64, 2, true)
    }

    pub fn riscv_f32_lt(a: u32, b: u32) -> (u8, bool) {
        fp_cmp(FP_F32, a as u64, b as u64, 0, false)
    }

    pub fn riscv_f32_lt_quiet(a: u32, b: u32) -> (u8, bool) {
        fp_cmp(FP_F32, a as u64, b as u64, 0, true)
    }

    pub fn riscv_f32_le(a: u32, b: u32) -> (u8, bool) {
        fp_cmp(FP_F32, a as u64, b as u64, 1, false)
    }

    pub fn riscv_f32_le_quiet(a: u32, b: u32) -> (u8, bool) {
        fp_cmp(FP_F32, a as u64, b as u64, 1, true)
    }

    pub fn riscv_f32_eq(a: u32, b: u32) -> (u8, bool) {
        fp_cmp(FP_F32, a as u64, b as u64, 2, true)
    }

    pub fn riscv_f64_lt(a: u64, b: u64) -> (u8, bool) {
        fp_cmp(FP_F64, a as u64, b as u64, 0, false)
    }

    pub fn riscv_f64_lt_quiet(a: u64, b: u64) -> (u8, bool) {
        fp_cmp(FP_F64, a as u64, b as u64, 0, true)
    }

    pub fn riscv_f64_le(a: u64, b: u64) -> (u8, bool) {
        fp_cmp(FP_F64, a as u64, b as u64, 1, false)
    }

    pub fn riscv_f64_le_quiet(a: u64, b: u64) -> (u8, bool) {
        fp_cmp(FP_F64, a as u64, b as u64, 1, true)
    }

    pub fn riscv_f64_eq(a: u64, b: u64) -> (u8, bool) {
        fp_cmp(FP_F64, a as u64, b as u64, 2, true)
    }

    pub fn riscv_f16_round_to_int(rm: u8, a: u16, exact: bool) -> (u8, u16) {
        let (flags, bits) = fp_round_to_int(FP_F16, rm, a as u64, exact);
        (flags, bits as u16)
    }

    pub fn riscv_f32_round_to_int(rm: u8, a: u32, exact: bool) -> (u8, u32) {
        let (flags, bits) = fp_round_to_int(FP_F32, rm, a as u64, exact);
        (flags, bits as u32)
    }

    pub fn riscv_f64_round_to_int(rm: u8, a: u64, exact: bool) -> (u8, u64) {
        let (flags, bits) = fp_round_to_int(FP_F64, rm, a as u64, exact);
        (flags, bits as u64)
    }

} // mod pure

#[cfg(test)]
mod fp_tests {
    use super::pure::*;

    const RNE: u8 = 0;
    const RTZ: u8 = 1;
    const RDN: u8 = 2;
    const RUP: u8 = 3;
    const RMM: u8 = 4;

    #[test]
    fn nan_canonicalization_and_snan() {
        // Payload/sign discarded; NV only for signaling inputs.
        assert_eq!(riscv_f32_add(RNE, 0x7fc00001, 0x3f800000), (0, 0x7fc00000));
        assert_eq!(riscv_f32_add(RNE, 0xffc12345, 0x3f800000), (0, 0x7fc00000));
        assert_eq!(
            riscv_f32_add(RNE, 0x7f800001, 0x3f800000),
            (FP_NV, 0x7fc00000)
        );
        assert_eq!(
            riscv_f64_mul(RNE, 0x7ff0000000000001, 0x3ff0000000000000),
            (FP_NV, 0x7ff8000000000000)
        );
        assert_eq!(riscv_f16_sqrt(RNE, 0x7e01), (0, 0x7e00));
        assert_eq!(riscv_f16_sqrt(RNE, 0x7d01), (FP_NV, 0x7e00));
        // Invalid non-NaN operations produce canonical NaN + NV.
        assert_eq!(
            riscv_f32_add(RNE, 0x7f800000, 0xff800000),
            (FP_NV, 0x7fc00000)
        );
        assert_eq!(
            riscv_f32_mul(RNE, 0x7f800000, 0x00000000),
            (FP_NV, 0x7fc00000)
        );
        assert_eq!(
            riscv_f32_div(RNE, 0x00000000, 0x00000000),
            (FP_NV, 0x7fc00000)
        );
        assert_eq!(
            riscv_f32_div(RNE, 0x7f800000, 0x7f800000),
            (FP_NV, 0x7fc00000)
        );
        assert_eq!(
            riscv_f64_sqrt(RNE, 0xbff0000000000000),
            (FP_NV, 0x7ff8000000000000)
        );
        // FMA: inf*0 is invalid even with a quiet-NaN addend.
        assert_eq!(
            riscv_f32_mul_add(RNE, 0x7f800000, 0x00000000, 0x7fc00000),
            (FP_NV, 0x7fc00000)
        );
        assert_eq!(
            riscv_f32_mul_add(RNE, 0x7f800000, 0x40000000, 0xff800000),
            (FP_NV, 0x7fc00000)
        );
    }

    #[test]
    fn infinities_and_zero_signs() {
        assert_eq!(
            riscv_f32_div(RNE, 0x3f800000, 0x00000000),
            (FP_DZ, 0x7f800000)
        );
        assert_eq!(
            riscv_f32_div(RNE, 0xbf800000, 0x80000000),
            (FP_DZ, 0x7f800000)
        );
        assert_eq!(riscv_f32_div(RNE, 0x3f800000, 0x7f800000), (0, 0x00000000));
        assert_eq!(riscv_f32_div(RNE, 0xbf800000, 0x7f800000), (0, 0x80000000));
        assert_eq!(riscv_f32_add(RNE, 0x80000000, 0x80000000), (0, 0x80000000));
        assert_eq!(riscv_f32_add(RNE, 0x80000000, 0x00000000), (0, 0x00000000));
        assert_eq!(riscv_f32_add(RDN, 0x80000000, 0x00000000), (0, 0x80000000));
        assert_eq!(riscv_f32_sub(RNE, 0x3f800000, 0x3f800000), (0, 0x00000000));
        assert_eq!(riscv_f32_sub(RDN, 0x3f800000, 0x3f800000), (0, 0x80000000));
        assert_eq!(riscv_f32_mul(RNE, 0xbf800000, 0x00000000), (0, 0x80000000));
        assert_eq!(
            riscv_f64_sqrt(RNE, 0x8000000000000000),
            (0, 0x8000000000000000)
        );
        assert_eq!(
            riscv_f32_mul_add(RNE, 0x40000000, 0x40400000, 0xc0c00000),
            (0, 0x00000000)
        );
        assert_eq!(
            riscv_f32_mul_add(RDN, 0x40000000, 0x40400000, 0xc0c00000),
            (0, 0x80000000)
        );
        assert_eq!(
            riscv_f32_mul_add(RNE, 0x80000000, 0x3f800000, 0x80000000),
            (0, 0x80000000)
        );
        assert_eq!(
            riscv_f32_mul_add(RNE, 0x80000000, 0x3f800000, 0x00000000),
            (0, 0x00000000)
        );
    }

    #[test]
    fn rounding_modes_halfway() {
        // 1 + 2^-24 in f64 is exactly halfway between f32 1.0 and
        // the next f32 above it.
        let halfway = 0x3ff0000010000000u64;
        assert_eq!(riscv_f64_to_f32(RNE, halfway), (FP_NX, 0x3f800000));
        assert_eq!(riscv_f64_to_f32(RMM, halfway), (FP_NX, 0x3f800001));
        assert_eq!(riscv_f64_to_f32(RTZ, halfway), (FP_NX, 0x3f800000));
        assert_eq!(riscv_f64_to_f32(RUP, halfway), (FP_NX, 0x3f800001));
        assert_eq!(riscv_f64_to_f32(RDN, halfway), (FP_NX, 0x3f800000));
        let neg = halfway | 0x8000000000000000;
        assert_eq!(riscv_f64_to_f32(RNE, neg), (FP_NX, 0xbf800000));
        assert_eq!(riscv_f64_to_f32(RDN, neg), (FP_NX, 0xbf800001));
        assert_eq!(riscv_f64_to_f32(RUP, neg), (FP_NX, 0xbf800000));
        assert_eq!(riscv_f64_to_f32(RMM, neg), (FP_NX, 0xbf800001));
        // Sticky above halfway rounds up even under RNE.
        assert_eq!(
            riscv_f32_add(RNE, 0x3f800000, 0x33800001),
            (FP_NX, 0x3f800001)
        );
        assert_eq!(
            riscv_f32_add(RNE, 0x3f800000, 0x33800000),
            (FP_NX, 0x3f800000)
        );
    }

    #[test]
    fn overflow_by_mode() {
        let max = 0x7f7fffffu32;
        assert_eq!(riscv_f32_add(RNE, max, max), (FP_OF | FP_NX, 0x7f800000));
        assert_eq!(riscv_f32_add(RMM, max, max), (FP_OF | FP_NX, 0x7f800000));
        assert_eq!(riscv_f32_add(RTZ, max, max), (FP_OF | FP_NX, max));
        assert_eq!(riscv_f32_add(RDN, max, max), (FP_OF | FP_NX, max));
        assert_eq!(riscv_f32_add(RUP, max, max), (FP_OF | FP_NX, 0x7f800000));
        assert_eq!(
            riscv_f32_add(RDN, max | 0x80000000, max | 0x80000000),
            (FP_OF | FP_NX, 0xff800000)
        );
        assert_eq!(
            riscv_f32_add(RUP, max | 0x80000000, max | 0x80000000),
            (FP_OF | FP_NX, 0xff7fffff)
        );
        assert_eq!(riscv_f32_to_f16(RNE, max), (FP_OF | FP_NX, 0x7c00));
    }

    #[test]
    fn subnormals_and_tininess_after_rounding() {
        // Exact subnormal arithmetic: no UF.
        assert_eq!(riscv_f16_add(RNE, 0x0001, 0x0001), (0, 0x0002));
        assert_eq!(riscv_f32_to_f64(RNE, 0x00000001), (0, 0x36a0000000000000));
        assert_eq!(riscv_f16_to_f32(RNE, 0x0001), (0, 0x33800000));
        // Tiny inexact to zero / smallest subnormal: UF|NX.
        assert_eq!(riscv_f32_to_f16(RNE, 0x00000001), (FP_UF | FP_NX, 0x0000));
        assert_eq!(riscv_f32_to_f16(RUP, 0x00000001), (FP_UF | FP_NX, 0x0001));
        assert_eq!(riscv_f32_to_f16(RDN, 0x80000001), (FP_UF | FP_NX, 0x8001));
        // Exact value (1 - 2^-24) * 2^-126 rounds up to the
        // smallest normal but is still tiny (unbounded-exponent
        // rounding stays below 2^-126): UF|NX.
        assert_eq!(
            riscv_f64_to_f32(RNE, 0x380fffffe0000000),
            (FP_UF | FP_NX, 0x00800000)
        );
        assert_eq!(
            riscv_f64_to_f32(RTZ, 0x380fffffe0000000),
            (FP_UF | FP_NX, 0x007fffff)
        );
        assert_eq!(
            riscv_f32_mul(RMM, 0x00ffffff, 0xbf000000),
            (FP_UF | FP_NX, 0x80800000)
        );
        // At the unbounded midpoint 2^-126 - 2^-151, RNE carries to
        // 2^-126 even with unbounded exponent: NX only, no UF.
        assert_eq!(
            riscv_f64_to_f32(RNE, 0x380ffffff0000000),
            (FP_NX, 0x00800000)
        );
    }

    #[test]
    fn div_sqrt_correctly_rounded() {
        assert_eq!(
            riscv_f64_div(RNE, 0x3ff0000000000000, 0x4008000000000000),
            (FP_NX, 0x3fd5555555555555)
        );
        assert_eq!(
            riscv_f32_div(RNE, 0x3f800000, 0x40400000),
            (FP_NX, 0x3eaaaaab)
        );
        assert_eq!(
            riscv_f64_sqrt(RNE, 0x4000000000000000),
            (FP_NX, 0x3ff6a09e667f3bcd)
        );
        assert_eq!(riscv_f32_sqrt(RNE, 0x40800000), (0, 0x40000000));
        assert_eq!(riscv_f16_div(RNE, 0x3c00, 0x4200), (FP_NX, 0x3555));
    }

    #[test]
    fn fma_single_rounding() {
        // (1 + 2^-23)^2 - 1 = 2^-22 + 2^-46 exactly: half an ulp
        // at 2^-22. A double-rounded product would lose the
        // 2^-46 term entirely and report exact.
        assert_eq!(
            riscv_f32_mul_add(RNE, 0x3f800001, 0x3f800001, 0xbf800000),
            (FP_NX, 0x34800000)
        );
        assert_eq!(
            riscv_f32_mul_add(RUP, 0x3f800001, 0x3f800001, 0xbf800000),
            (FP_NX, 0x34800001)
        );
        assert_eq!(
            riscv_f64_mul_add(
                RNE,
                0x4000000000000000,
                0x4008000000000000,
                0x3ff0000000000000
            ),
            (0, 0x401c000000000000)
        );
    }

    #[test]
    fn fp_to_int_saturation() {
        assert_eq!(riscv_f32_to_i32(RNE, 0x7fc00000), (FP_NV, 0x7fffffff));
        assert_eq!(riscv_f32_to_i32(RNE, 0xff800000), (FP_NV, 0x80000000));
        assert_eq!(riscv_f32_to_i32(RNE, 0x4f000000), (FP_NV, 0x7fffffff)); // 2^31
        assert_eq!(riscv_f32_to_ui32(RNE, 0x7fc00000), (FP_NV, 0xffffffff));
        assert_eq!(
            riscv_f64_to_i64(RNE, 0x43e0000000000000),
            (FP_NV, 0x7fffffffffffffff)
        ); // 2^63
        assert_eq!(
            riscv_f64_to_ui64(RNE, 0x43f0000000000000),
            (FP_NV, 0xffffffffffffffff)
        ); // 2^64
        assert_eq!(
            riscv_f64_to_i64(RNE, 0xc3e0000000000000),
            (0, 0x8000000000000000)
        ); // -2^63 exact
           // Negative fractions to unsigned: rounds to -1 is invalid,
           // rounds to 0 is valid with NX.
        assert_eq!(riscv_f32_to_ui32(RNE, 0xbf666666), (FP_NV, 0)); // -0.9
        assert_eq!(riscv_f32_to_ui32(RNE, 0xbecccccd), (FP_NX, 0)); // -0.4
        assert_eq!(riscv_f32_to_ui32(RNE, 0xbf000000), (FP_NX, 0)); // -0.5 tie to even 0
        assert_eq!(riscv_f32_to_ui32(RMM, 0xbf000000), (FP_NV, 0));
        assert_eq!(riscv_f32_to_ui32(RDN, 0x80000001), (FP_NV, 0)); // -tiny rounds to -1
        assert_eq!(riscv_f32_to_i32(RNE, 0x40200000), (FP_NX, 2)); // 2.5 tie to even
        assert_eq!(riscv_f32_to_i32(RMM, 0x40200000), (FP_NX, 3));
        assert_eq!(riscv_f32_to_i32(RTZ, 0xc0200000), (FP_NX, 0xfffffffe)); // -2.5 -> -2
    }

    #[test]
    fn int_to_fp_and_fp_to_fp() {
        assert_eq!(
            riscv_i64_to_f64(RNE, 0x7fffffffffffffff),
            (FP_NX, 0x43e0000000000000)
        );
        assert_eq!(riscv_ui32_to_f32(RNE, 0xffffffff), (FP_NX, 0x4f800000));
        assert_eq!(riscv_i32_to_f16(RNE, 0xffffffff), (0, 0xbc00));
        assert_eq!(riscv_i32_to_f64(RNE, 0x80000000), (0, 0xc1e0000000000000));
        assert_eq!(
            riscv_ui64_to_f16(RNE, 0xffffffffffffffff),
            (FP_OF | FP_NX, 0x7c00)
        );
        assert_eq!(
            riscv_ui64_to_f16(RTZ, 0xffffffffffffffff),
            (FP_OF | FP_NX, 0x7bff)
        );
        // Widening is exact; NaN canonicalizes to destination.
        assert_eq!(riscv_f16_to_f32(RNE, 0x7e01), (0, 0x7fc00000));
        assert_eq!(riscv_f16_to_f32(RNE, 0x7dff), (FP_NV, 0x7fc00000));
        assert_eq!(riscv_f32_to_f64(RNE, 0x3f800000), (0, 0x3ff0000000000000));
        // bf16: halfway 1 + 2^-8, sNaN/qNaN canonical 0x7fc0.
        assert_eq!(riscv_f32_to_bf16(RNE, 0x3f808000), (FP_NX, 0x3f80));
        assert_eq!(riscv_f32_to_bf16(RMM, 0x3f808000), (FP_NX, 0x3f81));
        assert_eq!(riscv_f32_to_bf16(RNE, 0x7f800001), (FP_NV, 0x7fc0));
        assert_eq!(riscv_f32_to_bf16(RNE, 0x7fc00001), (0, 0x7fc0));
        assert_eq!(riscv_f16_add(RNE, 0x3e00, 0x4000), (0, 0x4300)); // 1.5 + 2.0
    }

    #[test]
    fn comparisons() {
        assert_eq!(riscv_f32_lt(0x7fc00000, 0x3f800000), (FP_NV, false));
        assert_eq!(riscv_f32_lt_quiet(0x7fc00000, 0x3f800000), (0, false));
        assert_eq!(riscv_f32_lt_quiet(0x7f800001, 0x3f800000), (FP_NV, false));
        assert_eq!(riscv_f32_le(0x3f800000, 0x7fc00000), (FP_NV, false));
        assert_eq!(riscv_f32_le_quiet(0x3f800000, 0x7fc00000), (0, false));
        assert_eq!(riscv_f32_eq(0x7fc00000, 0x7fc00000), (0, false));
        assert_eq!(riscv_f32_eq(0x7f800001, 0x3f800000), (FP_NV, false));
        assert_eq!(riscv_f32_eq(0x80000000, 0x00000000), (0, true));
        assert_eq!(riscv_f32_lt(0xbf800000, 0x3f800000), (0, true));
        assert_eq!(
            riscv_f64_le(0x7ff0000000000000, 0x7ff0000000000000),
            (0, true)
        );
        assert_eq!(riscv_f16_lt(0x0001, 0x0400), (0, true)); // subnormal < min normal
    }

    #[test]
    fn round_to_int_exact_flag() {
        assert_eq!(
            riscv_f32_round_to_int(RNE, 0x40200000, true),
            (FP_NX, 0x40000000)
        ); // 2.5 -> 2
        assert_eq!(
            riscv_f32_round_to_int(RNE, 0x40200000, false),
            (0, 0x40000000)
        );
        assert_eq!(
            riscv_f32_round_to_int(RNE, 0x40600000, true),
            (FP_NX, 0x40800000)
        ); // 3.5 -> 4
        assert_eq!(
            riscv_f32_round_to_int(RMM, 0xc0200000, true),
            (FP_NX, 0xc0400000)
        ); // -2.5 -> -3
        assert_eq!(
            riscv_f32_round_to_int(RUP, 0x00000001, true),
            (FP_NX, 0x3f800000)
        ); // tiny -> 1
        assert_eq!(
            riscv_f32_round_to_int(RTZ, 0xbf800000, true),
            (0, 0xbf800000)
        ); // -1 exact
        assert_eq!(
            riscv_f32_round_to_int(RNE, 0x7f800001, true),
            (FP_NV, 0x7fc00000)
        );
        assert_eq!(
            riscv_f32_round_to_int(RNE, 0x7fc00001, true),
            (0, 0x7fc00000)
        );
        assert_eq!(
            riscv_f32_round_to_int(RNE, 0x7f800000, true),
            (0, 0x7f800000)
        );
        assert_eq!(
            riscv_f64_round_to_int(RDN, 0x3fe0000000000000, true),
            (FP_NX, 0x0000000000000000)
        ); // 0.5 -> 0
        assert_eq!(
            riscv_f64_round_to_int(RDN, 0xbfe0000000000000, true),
            (FP_NX, 0xbff0000000000000)
        ); // -0.5 -> -1
    }

    // Secondary sanity only: RNE results against host FP for
    // non-NaN cases. The primary verification is the directed
    // cases above plus differential testing against Berkeley
    // SoftFloat (see section header); host FP appears only here.
    #[test]
    fn host_rne_sanity() {
        let mut state: u64 = 0x9e3779b97f4a7c15;
        let mut next = move || {
            state ^= state.wrapping_shl(13);
            state ^= state.wrapping_shr(7);
            state ^= state.wrapping_shl(17);
            state
        };
        let mut checked = 0u32;
        for _ in 0..20000 {
            let a = next();
            let b = next();
            let (fa, fb) = (f64::from_bits(a), f64::from_bits(b));
            if fa.is_nan() || fb.is_nan() {
                continue;
            }
            for (ours, host) in [
                (riscv_f64_add(RNE, a, b).1, (fa + fb).to_bits()),
                (riscv_f64_sub(RNE, a, b).1, (fa - fb).to_bits()),
                (riscv_f64_mul(RNE, a, b).1, (fa * fb).to_bits()),
                (riscv_f64_div(RNE, a, b).1, (fa / fb).to_bits()),
            ] {
                if f64::from_bits(host).is_nan() {
                    assert_eq!(ours, 0x7ff8000000000000);
                } else {
                    assert_eq!(ours, host);
                }
                checked += 1;
            }
            if fa >= 0.0 {
                assert_eq!(riscv_f64_sqrt(RNE, a).1, fa.sqrt().to_bits());
                checked += 1;
            }
            let (a32, b32) = (a as u32, b as u32);
            let (fa, fb) = (f32::from_bits(a32), f32::from_bits(b32));
            if !fa.is_nan() && !fb.is_nan() {
                let host = (fa * fb).to_bits();
                if f32::from_bits(host).is_nan() {
                    assert_eq!(riscv_f32_mul(RNE, a32, b32).1, 0x7fc00000);
                } else {
                    assert_eq!(riscv_f32_mul(RNE, a32, b32).1, host);
                }
                checked += 1;
            }
        }
        assert!(checked > 50000);
    }
}
