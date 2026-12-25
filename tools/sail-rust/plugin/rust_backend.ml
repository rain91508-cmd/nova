(* Sail -> Rust backend plugin (Nova P1+P2).
   Subset: bits(n<=128)->u8/u16/u32/u64/u128, bounded int/range->usize,
   int->i128, vector(n,T)->[T;n] (literal reversed: Sail vector literals
   are indexed high-to-low), struct->struct, union/enum->enum,
   Ok*/Err* outcome unions -> Result<T, Fault>, match/if/foreach.
   Primitive-cut substitution: currentlyEnabled/hartSupports calls and
   xlen/log2_xlen/xlen_bytes reads in sliced code are lowered to fields
   of an `enables: Enables` parameter threaded through sliced functions
   (the decode entry already takes it). Everything outside the subset
   is a lint error with location, collected and reported; silent skips
   are errors unless the definition is a listed primitive/cut. *)
open Libsail
open Ast
open Ast_defs
open Ast_util
open Ast_compare

let entries : string list ref = ref []
let errors : string list ref = ref []
let stats = Hashtbl.create 32
let bump k = Hashtbl.replace stats k (1 + (try Hashtbl.find stats k with Not_found -> 0))
let current_def = ref ""
let err loc msg = errors := Printf.sprintf "%s: %s [in %s]" (Reporting.loc_to_string loc) msg !current_def :: !errors

let ctor_type : (string, string) Hashtbl.t = Hashtbl.create 64
let valspec_ty : (string, typquant * typ) Hashtbl.t = Hashtbl.create 64
let register_names : (string, unit) Hashtbl.t = Hashtbl.create 16
let primitives =
  [ "add_vec"; "sub_vec"; "mul_vec"; "and_vec"; "or_vec"; "xor_vec"; "not_vec";
    "shiftl"; "shiftr"; "shift_bits_left"; "shift_bits_right"; "shift_bits_right_arith";
    "sail_shiftleft"; "sail_shiftright"; "sail_arith_shiftright";
    "eq_bits"; "neq_bits"; "eq_anything"; "eq_bool";
    "zero_extend"; "sign_extend"; "sail_zero_extend"; "sail_sign_extend";
    "zeros"; "ones"; "sail_zeros"; "sail_ones"; "bool_to_bit"; "bool_bit_forwards";
    "bit_to_bool"; "vector_access"; "bitvector_access"; "plain_vector_access";
    "append_bits"; "bitvector_concat"; "signed"; "unsigned";
    "(operator <_s)"; "(operator >_s)"; "(operator <=_s)"; "(operator >=_s)";
    "(operator <_u)"; "(operator >_u)"; "(operator <=_u)"; "(operator >=_u)";
    "rotate_bits_left"; "rotate_bits_right"; "rotatel"; "rotater";
    "count_ones"; "count_leading_zeros"; "count_trailing_zeros";
    "rev8"; "brev8"; "carryless_mul"; "carryless_mulr";
    "to_bits"; "get_slice_int"; "internal_error";
    "currentlyEnabled"; "hartSupports"; "bitvector_update"; "get_sew";
    "in32BitMode"; "virtual_memory_supported"; "zicfiss_xSSE"; "validDoubleRegs";
    "reverse_bits"; "eq_vec"; "neq_vec"; "add_bits"; "sub_bits"; "mul_bits";
    "reserved_behavior"; "neq_anything"; "__id"; "not"; "to_bits_truncate";
    "dec_str"; "undefined_Privilege"; "update_subrange_bits"; "getbyte";
    (* P2 cuts: callbacks are no-ops, platform pending / seed entropy
       are SysState snapshot inputs, csr_name_map is naming only. *)
    "csr_read_callback"; "csr_write_callback"; "long_csr_write_callback";
    "event_csr_write_callback"; "event_callback"; "csr_name_map";
    "get_16_random_bits"; "external_interrupts_pending";
    "supervisor_software_interrupt_pending";
    "machine_software_interrupt_pending";
    "guest_external_interrupts_pending"; "sail_barrier";
    "bool_bit_backwards"; "access_vec"; "subrange_bits";
    "vector_subrange"; "concat"; "equal"; "vector_update_subrange";
    "(operator ==>)";
    (* Generic helpers + naming/string cuts + Sdtrig list-config cuts.
       Strings in the sliced closure are names/messages only, lowered
       to u64 0. The Sdtrig trigger list is config-pinned (4 configs,
       tselects 0..7); find_trigger_config_at/info_at_index are cut to
       that pinned config, documented in sail/PATCHES.md. *)
    "neq_int"; "min_int"; "max_int"; "quot_positive_round_zero";
    "rem_positive_round_zero"; "concat_str"; "sail_mask"; "trunc"; "to_bits_checked";
    "lowest_index_of"; "least_significant_zero"; "highest_index_of";
    "least_significant_one"; "most_significant_zero";
    "most_significant_one"; "hex_bits_backwards";
    "hex_bits_backwards_matches"; "print_log"; "print_endline";
    "bits_str"; "hex_bits_str"; "idx_is_member"; "collect_info";
    "info_at_index"; "find_trigger_config_at"; "tselects_of_config";
    (* P3 SoftFloat cuts: riscv_f* vals lower to the exact FP
       runtime via crate::isa::pure; see softfloat_runtime. *)
    "riscv_f16Add"; "riscv_f16Sub"; "riscv_f16Mul"; "riscv_f16Div";
    "riscv_f32Add"; "riscv_f32Sub"; "riscv_f32Mul"; "riscv_f32Div";
    "riscv_f64Add"; "riscv_f64Sub"; "riscv_f64Mul"; "riscv_f64Div";
    "riscv_f16MulAdd"; "riscv_f32MulAdd"; "riscv_f64MulAdd"; "riscv_f16Sqrt";
    "riscv_f32Sqrt"; "riscv_f64Sqrt"; "riscv_f16ToI32"; "riscv_f16ToUi32";
    "riscv_i32ToF16"; "riscv_ui32ToF16"; "riscv_f16ToI64"; "riscv_f16ToUi64";
    "riscv_i64ToF16"; "riscv_ui64ToF16"; "riscv_f32ToI32"; "riscv_f32ToUi32";
    "riscv_i32ToF32"; "riscv_ui32ToF32"; "riscv_f32ToI64"; "riscv_f32ToUi64";
    "riscv_i64ToF32"; "riscv_ui64ToF32"; "riscv_f64ToI32"; "riscv_f64ToUi32";
    "riscv_i32ToF64"; "riscv_ui32ToF64"; "riscv_f64ToI64"; "riscv_f64ToUi64";
    "riscv_i64ToF64"; "riscv_ui64ToF64"; "riscv_f16ToF32"; "riscv_f16ToF64";
    "riscv_f32ToF64"; "riscv_f32ToF16"; "riscv_f64ToF16"; "riscv_f64ToF32";
    "riscv_f32ToBF16"; "riscv_f16Lt"; "riscv_f16Lt_quiet"; "riscv_f16Le";
    "riscv_f16Le_quiet"; "riscv_f16Eq"; "riscv_f32Lt"; "riscv_f32Lt_quiet";
    "riscv_f32Le"; "riscv_f32Le_quiet"; "riscv_f32Eq"; "riscv_f64Lt";
    "riscv_f64Lt_quiet"; "riscv_f64Le"; "riscv_f64Le_quiet"; "riscv_f64Eq";
    "riscv_f16roundToInt"; "riscv_f32roundToInt"; "riscv_f64roundToInt";
    "configured_triggers" ]

(* P3 SoftFloat runtime contract: each riscv_f* val in
   sail/model/core/softfloat_interface.sail lowers to a call of
   the exact FP runtime through crate::isa::pure::<snake_case>,
   where snake_case inserts _ before an uppercase letter that
   follows a lowercase letter or digit and in f16/f32/f64round
   (riscv_f32Add -> riscv_f32_add, riscv_f32MulAdd ->
   riscv_f32_mul_add, riscv_f32roundToInt ->
   riscv_f32_round_to_int, riscv_f32ToI32 -> riscv_f32_to_i32).
   Types follow the backend bits mapping: rm/fflags bits(3/5)
   -> u8, H/BF16 bits(16) -> u16, S/W bits(32) -> u32,
   D/L bits(64) -> u64, comparisons return (u8, bool). The
   runtime lives in src/isa/runtime.rs and is re-exported
   through src/isa/pure.rs under the pure path; it must be
   cl_pure-checked (summary descriptors) for the Ratchet
   driver. The generated header repeats the admitted
   signatures. riscv_f32ToBF16 is listed so a stray call is a
   named lint error, not a silent lowering: Zfbfmin is
   config-off and no admitted class reaches it. *)
let softfloat_runtime : (string * string * int * string) list =
  [ ("riscv_f16Add", "riscv_f16_add", 3, "riscv_f16_add(u8, u16, u16) -> (u8, u16)");
    ("riscv_f16Sub", "riscv_f16_sub", 3, "riscv_f16_sub(u8, u16, u16) -> (u8, u16)");
    ("riscv_f16Mul", "riscv_f16_mul", 3, "riscv_f16_mul(u8, u16, u16) -> (u8, u16)");
    ("riscv_f16Div", "riscv_f16_div", 3, "riscv_f16_div(u8, u16, u16) -> (u8, u16)");
    ("riscv_f32Add", "riscv_f32_add", 3, "riscv_f32_add(u8, u32, u32) -> (u8, u32)");
    ("riscv_f32Sub", "riscv_f32_sub", 3, "riscv_f32_sub(u8, u32, u32) -> (u8, u32)");
    ("riscv_f32Mul", "riscv_f32_mul", 3, "riscv_f32_mul(u8, u32, u32) -> (u8, u32)");
    ("riscv_f32Div", "riscv_f32_div", 3, "riscv_f32_div(u8, u32, u32) -> (u8, u32)");
    ("riscv_f64Add", "riscv_f64_add", 3, "riscv_f64_add(u8, u64, u64) -> (u8, u64)");
    ("riscv_f64Sub", "riscv_f64_sub", 3, "riscv_f64_sub(u8, u64, u64) -> (u8, u64)");
    ("riscv_f64Mul", "riscv_f64_mul", 3, "riscv_f64_mul(u8, u64, u64) -> (u8, u64)");
    ("riscv_f64Div", "riscv_f64_div", 3, "riscv_f64_div(u8, u64, u64) -> (u8, u64)");
    ("riscv_f16MulAdd", "riscv_f16_mul_add", 4, "riscv_f16_mul_add(u8, u16, u16, u16) -> (u8, u16)");
    ("riscv_f32MulAdd", "riscv_f32_mul_add", 4, "riscv_f32_mul_add(u8, u32, u32, u32) -> (u8, u32)");
    ("riscv_f64MulAdd", "riscv_f64_mul_add", 4, "riscv_f64_mul_add(u8, u64, u64, u64) -> (u8, u64)");
    ("riscv_f16Sqrt", "riscv_f16_sqrt", 2, "riscv_f16_sqrt(u8, u16) -> (u8, u16)");
    ("riscv_f32Sqrt", "riscv_f32_sqrt", 2, "riscv_f32_sqrt(u8, u32) -> (u8, u32)");
    ("riscv_f64Sqrt", "riscv_f64_sqrt", 2, "riscv_f64_sqrt(u8, u64) -> (u8, u64)");
    ("riscv_f16ToI32", "riscv_f16_to_i32", 2, "riscv_f16_to_i32(u8, u16) -> (u8, u32)");
    ("riscv_f16ToUi32", "riscv_f16_to_ui32", 2, "riscv_f16_to_ui32(u8, u16) -> (u8, u32)");
    ("riscv_i32ToF16", "riscv_i32_to_f16", 2, "riscv_i32_to_f16(u8, u32) -> (u8, u16)");
    ("riscv_ui32ToF16", "riscv_ui32_to_f16", 2, "riscv_ui32_to_f16(u8, u32) -> (u8, u16)");
    ("riscv_f16ToI64", "riscv_f16_to_i64", 2, "riscv_f16_to_i64(u8, u16) -> (u8, u64)");
    ("riscv_f16ToUi64", "riscv_f16_to_ui64", 2, "riscv_f16_to_ui64(u8, u16) -> (u8, u64)");
    ("riscv_i64ToF16", "riscv_i64_to_f16", 2, "riscv_i64_to_f16(u8, u64) -> (u8, u16)");
    ("riscv_ui64ToF16", "riscv_ui64_to_f16", 2, "riscv_ui64_to_f16(u8, u64) -> (u8, u16)");
    ("riscv_f32ToI32", "riscv_f32_to_i32", 2, "riscv_f32_to_i32(u8, u32) -> (u8, u32)");
    ("riscv_f32ToUi32", "riscv_f32_to_ui32", 2, "riscv_f32_to_ui32(u8, u32) -> (u8, u32)");
    ("riscv_i32ToF32", "riscv_i32_to_f32", 2, "riscv_i32_to_f32(u8, u32) -> (u8, u32)");
    ("riscv_ui32ToF32", "riscv_ui32_to_f32", 2, "riscv_ui32_to_f32(u8, u32) -> (u8, u32)");
    ("riscv_f32ToI64", "riscv_f32_to_i64", 2, "riscv_f32_to_i64(u8, u32) -> (u8, u64)");
    ("riscv_f32ToUi64", "riscv_f32_to_ui64", 2, "riscv_f32_to_ui64(u8, u32) -> (u8, u64)");
    ("riscv_i64ToF32", "riscv_i64_to_f32", 2, "riscv_i64_to_f32(u8, u64) -> (u8, u32)");
    ("riscv_ui64ToF32", "riscv_ui64_to_f32", 2, "riscv_ui64_to_f32(u8, u64) -> (u8, u32)");
    ("riscv_f64ToI32", "riscv_f64_to_i32", 2, "riscv_f64_to_i32(u8, u64) -> (u8, u32)");
    ("riscv_f64ToUi32", "riscv_f64_to_ui32", 2, "riscv_f64_to_ui32(u8, u64) -> (u8, u32)");
    ("riscv_i32ToF64", "riscv_i32_to_f64", 2, "riscv_i32_to_f64(u8, u32) -> (u8, u64)");
    ("riscv_ui32ToF64", "riscv_ui32_to_f64", 2, "riscv_ui32_to_f64(u8, u32) -> (u8, u64)");
    ("riscv_f64ToI64", "riscv_f64_to_i64", 2, "riscv_f64_to_i64(u8, u64) -> (u8, u64)");
    ("riscv_f64ToUi64", "riscv_f64_to_ui64", 2, "riscv_f64_to_ui64(u8, u64) -> (u8, u64)");
    ("riscv_i64ToF64", "riscv_i64_to_f64", 2, "riscv_i64_to_f64(u8, u64) -> (u8, u64)");
    ("riscv_ui64ToF64", "riscv_ui64_to_f64", 2, "riscv_ui64_to_f64(u8, u64) -> (u8, u64)");
    ("riscv_f16ToF32", "riscv_f16_to_f32", 2, "riscv_f16_to_f32(u8, u16) -> (u8, u32)");
    ("riscv_f16ToF64", "riscv_f16_to_f64", 2, "riscv_f16_to_f64(u8, u16) -> (u8, u64)");
    ("riscv_f32ToF64", "riscv_f32_to_f64", 2, "riscv_f32_to_f64(u8, u32) -> (u8, u64)");
    ("riscv_f32ToF16", "riscv_f32_to_f16", 2, "riscv_f32_to_f16(u8, u32) -> (u8, u16)");
    ("riscv_f64ToF16", "riscv_f64_to_f16", 2, "riscv_f64_to_f16(u8, u64) -> (u8, u16)");
    ("riscv_f64ToF32", "riscv_f64_to_f32", 2, "riscv_f64_to_f32(u8, u64) -> (u8, u32)");
    ("riscv_f32ToBF16", "riscv_f32_to_bf16", 2, "riscv_f32_to_bf16(u8, u32) -> (u8, u16)");
    ("riscv_f16Lt", "riscv_f16_lt", 2, "riscv_f16_lt(u16, u16) -> (u8, bool)");
    ("riscv_f16Lt_quiet", "riscv_f16_lt_quiet", 2, "riscv_f16_lt_quiet(u16, u16) -> (u8, bool)");
    ("riscv_f16Le", "riscv_f16_le", 2, "riscv_f16_le(u16, u16) -> (u8, bool)");
    ("riscv_f16Le_quiet", "riscv_f16_le_quiet", 2, "riscv_f16_le_quiet(u16, u16) -> (u8, bool)");
    ("riscv_f16Eq", "riscv_f16_eq", 2, "riscv_f16_eq(u16, u16) -> (u8, bool)");
    ("riscv_f32Lt", "riscv_f32_lt", 2, "riscv_f32_lt(u32, u32) -> (u8, bool)");
    ("riscv_f32Lt_quiet", "riscv_f32_lt_quiet", 2, "riscv_f32_lt_quiet(u32, u32) -> (u8, bool)");
    ("riscv_f32Le", "riscv_f32_le", 2, "riscv_f32_le(u32, u32) -> (u8, bool)");
    ("riscv_f32Le_quiet", "riscv_f32_le_quiet", 2, "riscv_f32_le_quiet(u32, u32) -> (u8, bool)");
    ("riscv_f32Eq", "riscv_f32_eq", 2, "riscv_f32_eq(u32, u32) -> (u8, bool)");
    ("riscv_f64Lt", "riscv_f64_lt", 2, "riscv_f64_lt(u64, u64) -> (u8, bool)");
    ("riscv_f64Lt_quiet", "riscv_f64_lt_quiet", 2, "riscv_f64_lt_quiet(u64, u64) -> (u8, bool)");
    ("riscv_f64Le", "riscv_f64_le", 2, "riscv_f64_le(u64, u64) -> (u8, bool)");
    ("riscv_f64Le_quiet", "riscv_f64_le_quiet", 2, "riscv_f64_le_quiet(u64, u64) -> (u8, bool)");
    ("riscv_f64Eq", "riscv_f64_eq", 2, "riscv_f64_eq(u64, u64) -> (u8, bool)");
    ("riscv_f16roundToInt", "riscv_f16_round_to_int", 3, "riscv_f16_round_to_int(u8, u16, bool) -> (u8, u16)");
    ("riscv_f32roundToInt", "riscv_f32_round_to_int", 3, "riscv_f32_round_to_int(u8, u32, bool) -> (u8, u32)");
    ("riscv_f64roundToInt", "riscv_f64_round_to_int", 3, "riscv_f64_round_to_int(u8, u64, bool) -> (u8, u64)") ]
let outcome_ctor : (string, string) Hashtbl.t = Hashtbl.create 32
let outcome_type : (string, string) Hashtbl.t = Hashtbl.create 32
let needs_enables : (string, unit) Hashtbl.t = Hashtbl.create 64
let needs_state : (string, unit) Hashtbl.t = Hashtbl.create 64
(* Scattered function clauses grouped by name, in model order:
   (pattern, guard, body). Dispatch is emitted at SD_end. *)
let scattered_clauses = Hashtbl.create 16
let scattered_sig : (string, typ) Hashtbl.t = Hashtbl.create 16
(* Phased helpers taking an explicit ctx: SysState parameter: calls
   pass the threaded __ctx there instead of an extra state argument,
   and enables comes from ctx.enables inside. *)
let ctx_param_fns : (string, unit) Hashtbl.t = Hashtbl.create 16
(* Emission context: current function has a threaded __ctx snapshot,
   and its Sail `return` must return (value, __ctx). *)
let cur_has_ctx = ref false
let cur_ret_tuple = ref false
(* SysState fields that are same-named Sail registers (phased.sail).
   Register reads/writes in sliced code cut to these snapshot fields;
   writes thread through __ctx and surface in the effect delta. *)
let sysstate_fields =
  [ "misa"; "mstatus"; "hstatus"; "vsstatus"; "menvcfg"; "senvcfg";
    "henvcfg"; "mseccfg"; "mie"; "mip"; "hvip"; "medeleg"; "mideleg";
    "hedeleg"; "hideleg"; "hgeie"; "vsie"; "vsip"; "mcounteren";
    "scounteren"; "hcounteren"; "mcountinhibit"; "satp"; "vsatp";
    "hgatp"; "fcsr"; "vcsr"; "vstart"; "vl"; "vtype"; "mcycle";
    "minstret"; "minstret_increment"; "mhpmcounter"; "mhpmevent";
    "pmpaddr_n"; "pmpcfg_n"; "mscratch"; "sscratch"; "vsscratch";
    "mepc"; "sepc"; "vsepc"; "mcause"; "scause"; "vscause"; "mtval";
    "stval"; "vstval"; "mtval2"; "htval"; "mtinst"; "htinst"; "mtvec";
    "stvec"; "vstvec"; "mvendorid"; "marchid"; "mimpid"; "mhartid";
    "mconfigptr"; "htimedelta"; "stimecmp"; "vstimecmp"; "mstateen0";
    "mstateen1"; "mstateen2"; "mstateen3"; "hstateen0"; "hstateen1";
    "hstateen2"; "hstateen3"; "sstateen0"; "sstateen1"; "sstateen2";
    "sstateen3"; "miselect"; "siselect"; "vsiselect"; "mcyclecfg";
    "minstretcfg"; "tselect"; "tcontrol"; "mcontext"; "scontext";
    "triggers"; "tinfos"; "ssp"; "elp"; "cur_inst"; "mtime";
    "jvt"; "mnscratch"; "mnepc"; "mncause"; "mnstatus";
    "mtimecmp" ]
(* Registers owned outside the snapshot: reads are platform inputs or
   fixed, writes are discarded. Documented in sail/PATCHES.md. *)
let cut_registers =
  [ "written_event_index"; "written_trigger_index"; "msip";
    "sig_msip"; "sig_meip"; "sig_seip"; "sig_ssip"; "sig_hgeip";
    "htif_tohost"; "htif_done"; "htif_exit_code"; "htif_cmd_write";
    "htif_payload_writes"; "htif_tohost_base"; "pc_reset_address" ]
let scattered_ctors : (string * (string * string)) list ref = ref []
let variant_fields n =
  if n = 1 then [ "value" ] else List.init n (fun i -> "f" ^ string_of_int i)
let type_names : (string, unit) Hashtbl.t = Hashtbl.create 64

let rust_ident s =
  match s with
  | "priv" | "type" | "match" | "ref" | "move" | "box" | "loop" | "where" | "async" | "await" | "dyn" | "impl" | "trait" | "in" | "mut" | "pub" | "fn" | "let" | "self" | "Self" | "super" | "crate" | "mod" | "use" | "const" | "static" | "unsafe" | "extern" | "true" | "false" | "as" | "break" | "continue" | "do" | "else" | "enum" | "for" | "if" | "return" | "struct" | "while" | "yield" | "abstract" | "become" | "final" | "macro" | "override" | "typeof" | "unsized" | "virtual" | "try" | "gen" -> s ^ "_"
  | _ ->
      let s = if String.starts_with ~prefix:"(operator " s then String.sub s 10 (String.length s - 11) else s in
      let s = match s with "<_s" -> "lt_signed_op" | ">_s" -> "gt_signed_op" | "<=_s" -> "le_signed_op" | ">=_s" -> "ge_signed_op" | "<_u" -> "lt_unsigned_op" | ">_u" -> "gt_unsigned_op" | "<=_u" -> "le_unsigned_op" | ">=_u" -> "ge_unsigned_op" | _ -> s in
      let s = String.map (fun c -> if c = '\'' || c = '.' || c = '-' || c = '#' || c = ' ' then '_' else c) s in
      if String.exists (fun c -> not (c >= 'a' && c <= 'z' || c >= 'A' && c <= 'Z' || c >= '0' && c <= '9' || c = '_')) s
      then "op_" ^ String.concat "_" (List.map (fun c ->
             match c with
             | '=' -> "eq" | '<' -> "lt" | '>' -> "gt" | '!' -> "bang"
             | '&' -> "and" | '|' -> "or" | '^' -> "xor" | '+' -> "plus"
             | '*' -> "star" | '/' -> "slash" | '%' -> "pct" | '@' -> "at"
             | ':' -> "colon" | '~' -> "tilde"
             | c -> String.make 1 c) (List.of_seq (String.to_seq s)))
      else s

(* Type names are PascalCased: the cl_pure macro only recognises
   Type::Variant paths with a capitalised type segment. *)
let type_rust_name : (string, string) Hashtbl.t = Hashtbl.create 64
let type_rust_used : (string, string) Hashtbl.t = Hashtbl.create 64
let rust_type_ident s =
  match Hashtbl.find_opt type_rust_name s with
  | Some r -> r
  | None ->
      let base =
        let s = rust_ident s in
        String.concat "" (List.map (fun part ->
          if part = "" then "" else
          String.make 1 (Char.uppercase_ascii part.[0])
          ^ String.sub part 1 (String.length part - 1))
          (String.split_on_char '_' s)) in
      (* PascalCasing is many-to-one (ext_status vs ExtStatus):
         first registration keeps the base name, later collisions
         get a numeric suffix, consistently at every use site. *)
      let rec fresh n =
        let cand = if n = 1 then base else base ^ string_of_int n in
        match Hashtbl.find_opt type_rust_used cand with
        | None -> cand
        | Some other when other = s -> cand
        | Some _ -> fresh (n + 1) in
      let r = fresh 1 in
      Hashtbl.replace type_rust_name s r;
      Hashtbl.replace type_rust_used r s;
      r

let rec nexp_const loc nexp = match nexp with
  | Nexp_aux (Nexp_constant n, _) -> Some (Z.to_int n)
  | Nexp_aux (Nexp_sum (a, b), _) -> Option.bind (nexp_const loc a) (fun x -> Option.map (( + ) x) (nexp_const loc b))
  | Nexp_aux (Nexp_minus (a, b), _) -> Option.bind (nexp_const loc a) (fun x -> Option.map (( - ) x) (nexp_const loc b))
  | Nexp_aux (Nexp_times (a, b), _) -> Option.bind (nexp_const loc a) (fun x -> Option.map (( * ) x) (nexp_const loc b))
  | Nexp_aux (Nexp_id id, _) ->
      (* xlen is config base.xlen; P1 slice pins RV64. Recorded assumption. *)
      (match string_of_id id with
       | "xlen" -> Some 64 | "log2_xlen" -> Some 6 | "xlen_bytes" -> Some 8
       | "vlen" -> Some 128 | "elen" -> Some 64
       | "regidx_bit_width" -> Some 5 | "physaddr_bits" -> Some 56
       | "geilen" -> Some 63 | "miselectlen" -> Some 12 | "siselectlen" -> Some 12
       | "num_triggers" -> Some 8 | "vlen_exp" -> Some 7 | "elen_exp" -> Some 6
       | "cache_block_size_exp" -> Some 6 | "reservation_set_size_exp" -> Some 3
       | "asidlen" -> Some 16 | "vmidlen" -> Some 14
       | "num_pmp_entries" -> Some 16 | "pmp_grain" -> Some 0
       | "hpmcounter_width" -> Some 64 | "hpmevent_width" -> Some 56
       | "max_num_triggers" -> Some 128
       | s -> err loc ("non-constant nexp id " ^ s); None)
  | Nexp_aux (Nexp_exp n, _) -> Option.map (fun x -> 1 lsl x) (nexp_const loc n)
  | Nexp_aux (Nexp_neg n, _) -> Option.map (fun x -> -x) (nexp_const loc n)
  | Nexp_aux (Nexp_app (id, [ n ]), _) when string_of_id id = "sizeof" ->
      nexp_const loc n
  | Nexp_aux (Nexp_if (c, t, e), _) ->
      let cs = Ast_util.string_of_n_constraint c in
      if cs = "false" || String.starts_with ~prefix:"base_E_enabled" cs
      then nexp_const loc e
      else if cs = "true" then nexp_const loc t
      else (err loc ("non-constant nexp if: " ^ cs); None)
  | Nexp_aux (Nexp_var _, _) -> None (* existential width; caller defaults *)
  | Nexp_aux (_, l) -> err l ("non-constant nexp: " ^ Ast_util.string_of_nexp nexp); None

let bits_rust n = if n <= 8 then "u8" else if n <= 16 then "u16" else if n <= 32 then "u32" else if n <= 64 then "u64" else "u128"
let signed_rust n = if n <= 8 then "i8" else if n <= 16 then "i16" else if n <= 32 then "i32" else if n <= 64 then "i64" else "i128"
let mask n = if n >= 128 then "0xffffffffffffffffffffffffffffffffu128" else if n >= 64 then "0xffffffffffffffffu128" else Printf.sprintf "0x%Lxu128" (Int64.pred (Int64.shift_left 1L n))

let rec rust_typ loc = function
  | Typ_aux (Typ_id id, _) -> (
      match string_of_id id with
      | "bool" -> "bool" | "unit" -> "()" | "int" -> "i128" | "nat" -> "i128" | "atom" -> "i128"
      | "string" -> "u64" (* naming only *)
      | "real" -> err loc "real type excluded"; "()"
      | s -> (match Hashtbl.find_opt outcome_type s with
              | Some payload -> "Result<" ^ payload ^ ", Fault>"
              | None -> rust_type_ident s))
  | Typ_aux (Typ_app (id, args), _) -> (
      match (string_of_id id, args) with
      | ("bits" | "bitvector"), [ A_aux (A_nexp n, _) ] -> (match nexp_const loc n with Some w -> bits_rust w | None -> "u64")
      | "vector", [ A_aux (A_nexp n, _); A_aux (A_typ t, _) ] ->
          Printf.sprintf "[%s; %d]" (rust_typ loc t) (Option.value (nexp_const loc n) ~default:0)
      | "range", _ -> "i128"
      | "int", _ -> "i128"
      | "atom", _ -> "i128"
      | "bool", _ -> "bool"
      | "atom_bool", _ -> "bool"
      | "option", [ A_aux (A_typ t, _) ] -> Printf.sprintf "Option<%s>" (rust_typ loc t)
      | "result", [ A_aux (A_typ t, _); A_aux (A_typ e, _) ] ->
          Printf.sprintf "Result<%s, %s>" (rust_typ loc t) (rust_typ loc e)
      | "list", _ -> "u64" (* config list cut, see Sdtrig cuts *)
      | s, _ -> err loc ("unsupported type application " ^ s); rust_type_ident s)
  | Typ_aux (Typ_tuple ts, _) -> "(" ^ String.concat ", " (List.map (rust_typ loc) ts) ^ ")"
  | Typ_aux (Typ_exist (_, _, t), _) -> rust_typ loc t
  | Typ_aux (Typ_var _, _) -> err loc "type variable (needs monomorphisation)"; "i128"
  | Typ_aux (Typ_fn (_, _), _) -> err loc "function type excluded"; "()"
  | Typ_aux (_, l) -> err l "unsupported type form"; "()"

let typ_width = function
  | Typ_aux (Typ_app (id, [ A_aux (A_nexp n, _) ]), l) when string_of_id id = "bits" || string_of_id id = "bitvector" -> nexp_const l n
  | _ -> None

let exp_typ (E_aux (_, (_, tannot))) =
  match Type_check.destruct_tannot tannot with Some (_, t) -> Some t | None -> None

let lit_rust loc = function
  | L_aux (L_unit, _) -> "()"
  | L_aux (L_true, _) -> "true"
  | L_aux (L_false, _) -> "false"
  | L_aux (L_num n, _) -> Z.to_string n ^ "i128"
  | L_aux (L_hex digits, _) ->
      let d = function Hex_0 -> '0' | Hex_1 -> '1' | Hex_2 -> '2' | Hex_3 -> '3' | Hex_4 -> '4' | Hex_5 -> '5' | Hex_6 -> '6' | Hex_7 -> '7' | Hex_8 -> '8' | Hex_9 -> '9' | Hex_A -> 'a' | Hex_B -> 'b' | Hex_C -> 'c' | Hex_D -> 'd' | Hex_E -> 'e' | Hex_F -> 'f' in
      let s = String.concat "" (List.map (fun (Non_empty (h, t)) -> String.of_seq (List.to_seq (List.map d (h :: t)))) digits) in
      "0x" ^ s
  | L_aux (L_bin digits, _) ->
      let d = function Bin_0 -> '0' | Bin_1 -> '1' in
      let s = String.concat "" (List.map (fun (Non_empty (h, t)) -> String.of_seq (List.to_seq (List.map d (h :: t)))) digits) in
      "0b" ^ s
  | L_aux (L_string _, l) -> ignore l; "0" (* naming/message only *)
  | L_aux (L_real _, _) -> err loc "real literal excluded"; "()"

let rec pat_rust = function
  | P_aux (P_id id, _) ->
      let n = string_of_id id in
      (match Hashtbl.find_opt ctor_type n with
       | Some ("option" | "result") -> rust_ident n
       | Some t -> rust_type_ident t ^ "::" ^ rust_ident n
       | None -> rust_ident n)
  | P_aux (P_wild, _) -> "_"
  | P_aux (P_lit lit, (loc, _)) -> lit_rust loc lit
  | P_aux (P_tuple ps, _) -> "(" ^ String.concat ", " (List.map pat_rust ps) ^ ")"
  | P_aux (P_app (id, ps), (loc, _)) ->
      let c = string_of_id id in
      let qual = match Hashtbl.find_opt outcome_ctor c with
        | Some k -> k
        | None -> (match Hashtbl.find_opt ctor_type c with
                   | Some ("option" | "result") -> rust_ident c
                   | Some t -> rust_type_ident t ^ "::" ^ rust_ident c
                   | None -> rust_ident c) in
      ignore loc;
      let ps = match ps with
        | [ P_aux (P_tuple ps', _) ] -> ps'
        | _ -> ps in
      (match ps with
       | [] when qual = "Some" || qual = "Ok" || qual = "Err" ->
           qual ^ "(_)"
       | [] -> qual
       | [ P_aux (P_lit (L_aux (L_unit, _)), _) ]
         when qual = "Some" || qual = "Ok" || qual = "Err" ->
           qual ^ "(_)"
       | [ P_aux (P_lit (L_aux (L_unit, _)), _) ] -> qual
       | [ p ] when qual = "Some" || qual = "Ok" || qual = "Err" ->
           qual ^ "(" ^ pat_rust p ^ ")"
       | _ -> qual ^ " { " ^ String.concat ", "
                (List.map2 (fun f p -> f ^ ": " ^ pat_rust p)
                   (variant_fields (List.length ps)) ps) ^ " }")
  | P_aux (P_as (p, id), _) -> rust_ident (string_of_id id) ^ " @ " ^ pat_rust p
  | P_aux (P_typ (_, p), _) -> pat_rust p
  | P_aux (P_struct (_, fields, _), _) ->
      "{ " ^ String.concat ", " (List.map (fun (id, p) -> rust_ident (string_of_id id) ^ ": " ^ pat_rust p) fields) ^ ", .. }"
  | P_aux (P_vector ps, _) -> "[" ^ String.concat ", " (List.map pat_rust ps) ^ "]"
  | P_aux (_, (loc, _)) -> err loc "unsupported pattern"; "_"

let pat_typ (P_aux (_, (_, tannot))) =
  match Type_check.destruct_tannot tannot with Some (_, t) -> Some t | None -> None

let pat_width p = match pat_typ p with Some t -> typ_width t | None -> None

(* Lower a vector-concat pattern (realised mapping backwards clauses)
   against scrutinee expression [scrut] of width [w]: returns
   (pre-bindings, conditions, post-bindings). Literal segment bits
   become equality conditions; variable/subrange segments become
   extraction bindings; sub-mapping applications call the realised
   backwards function and require Some (unwrap deferred to
   post-bindings, after the conditions hold). This is how encdec
   patterns are emitted without duplicating them. *)
let rec concat_pat scrut w segs =
  let total = List.fold_left (fun a p -> a + Option.value (pat_width p) ~default:0) 0 segs in
  let shift = ref (w - total) in
  let conds = ref [] and pre = ref [] and post = ref []
  and subrange_vars = Hashtbl.create 8 in
  let seg_expr sw =
    let sh = !shift in
    shift := sh + sw;
    Printf.sprintf "(((%s as u128).wrapping_shr(%d)) & %s)" scrut sh (mask sw)
  in
  let rec seg p =
    let sw = Option.value (pat_width p) ~default:0 in
    match p with
    | P_aux (P_lit lit, (loc, _)) ->
        conds := Printf.sprintf "(%s == %s as u128)" (seg_expr sw) (lit_rust loc lit) :: !conds
    | P_aux (P_wild, _) -> ignore (seg_expr sw)
    | P_aux (P_id id, _) ->
        (match Hashtbl.find_opt ctor_type (string_of_id id) with
         | Some _ -> conds := Printf.sprintf "(%s == %s as u128)" (seg_expr sw)
                       (pat_rust p) :: !conds
         | None -> pre := Printf.sprintf "let %s: %s = (%s) as %s;"
                       (rust_ident (string_of_id id)) (bits_rust sw)
                       (seg_expr sw) (bits_rust sw) :: !pre)
    | P_aux (P_vector_subrange (id, n, m), _) ->
        let name = rust_ident (string_of_id id) in
        let hi = Z.to_int n and lo = Z.to_int m in
        let cur = Option.value (Hashtbl.find_opt subrange_vars name) ~default:0 in
        Hashtbl.replace subrange_vars name (max cur (max hi lo + 1));
        pre := Printf.sprintf "%s = %s | ((%s).wrapping_shl(%d));"
                 name name (seg_expr sw) (min hi lo) :: !pre
    | P_aux (P_app (id, [ sub ]), (loc, _)) ->
        let f = rust_ident (string_of_id id) ^ "_backwards" in
        let arg = Printf.sprintf "(%s) as %s" (seg_expr sw) (bits_rust sw) in
        let arg = if Hashtbl.mem needs_enables (string_of_id id ^ "_backwards")
                  then arg ^ ", enables" else arg in
        let tmp = Printf.sprintf "__sub_%d" (List.length !pre + List.length !conds) in
        pre := Printf.sprintf "let %s = %s(%s);" tmp f arg :: !pre;
        conds := Printf.sprintf "%s.is_some()" tmp :: !conds;
        (match sub with
         | P_aux (P_id sid, _) when not (Hashtbl.mem ctor_type (string_of_id sid)) ->
             post := Printf.sprintf "let %s = %s.unwrap();"
                       (rust_ident (string_of_id sid)) tmp :: !post
         | P_aux (P_wild, _) -> ()
         | _ -> err loc "unsupported sub-mapping pattern")
    | P_aux (P_vector_concat subsegs, _) ->
        let e = seg_expr sw in
        let (a, c, b) = concat_pat (Printf.sprintf "(%s)" e) sw subsegs in
        pre := a @ !pre; conds := c @ !conds; post := b @ !post
    | P_aux (P_typ (_, inner), _) -> seg inner
    | P_aux (P_as (inner, id), _) ->
        let e = seg_expr sw in
        pre := Printf.sprintf "let %s: %s = (%s) as %s;"
                 (rust_ident (string_of_id id)) (bits_rust sw) e (bits_rust sw) :: !pre;
        let (a, c, b) = concat_pat (Printf.sprintf "(%s)" e) sw [ inner ] in
        pre := a @ !pre; conds := c @ !conds; post := b @ !post
    | P_aux (_, (loc, _)) -> err loc "unsupported concat segment pattern"; ignore (seg_expr sw)
  in
  List.iter seg (List.rev segs);
  let decls = Hashtbl.fold (fun name _ acc ->
    Printf.sprintf "let mut %s: u128 = 0;" name :: acc) subrange_vars [] in
  let shadows = Hashtbl.fold (fun name width acc ->
    Printf.sprintf "let %s: %s = %s as %s;" name (bits_rust width) name (bits_rust width) :: acc)
    subrange_vars [] in
  (decls @ List.rev !pre, List.rev !conds, List.rev !post @ shadows)


(* Config pins: scalar leaves of sail/config/nova_rv64_v128_e64.json,
   baked at generation time. Unknown paths are lint errors, never a
   silent default. Formatting follows the Sail type at the use site. *)
let config_pins =
  [ ("base.xlen", "64");
    ("base.E", "false");
    ("base.misa.implemented", "true");
    ("base.misa.has_non_standard_extensions", "false");
    ("base.writable_fiom", "true");
    ("base.writable_hpm_counters", "0xFFFFFFFF");
    ("base.hpmcounter_width_bits", "64");
    ("base.hpmevent_width_bits", "56");
    ("base.hpmcounter_increments_in_self_hpmevent_write", "false");
    ("base.scounteren_writable_bits", "0xFFFFFFFF");
    ("base.mcounteren_writable_bits", "0xFFFFFFFF");
    ("base.hcounteren_writable_bits", "0xFFFFFFFF");
    ("base.mcountinhibit.supported", "true");
    ("base.mcountinhibit.writable_bits", "0xFFFFFFFD");
    ("base.mtvec.direct.supported", "true");
    ("base.mtvec.direct.base_alignment", "2");
    ("base.mtvec.vectored.supported", "true");
    ("base.mtvec.vectored.base_alignment", "2");
    ("base.stvec.direct.supported", "true");
    ("base.stvec.vectored.supported", "true");
    ("base.stvec.vectored.base_alignment", "2");
    ("base.vstvec.direct.supported", "true");
    ("base.vstvec.vectored.supported", "true");
    ("base.vstvec.vectored.base_alignment", "2");
    ("base.medeleg.delegatable_bits", "0x0000000000fcb7FF");
    ("base.mideleg.delegatable_bits", "0x0000000000002222");
    ("base.mideleg.read_only_one_bits", "0x0000000000000000");
    ("base.xtval_nonzero.illegal_instruction", "true");
    ("base.xtval_nonzero.virtual_instruction", "true");
    ("base.xtval_nonzero.software_breakpoint", "true");
    ("base.xtval_nonzero.hardware_breakpoint", "true");
    ("base.xtval_nonzero.load_address_misaligned", "true");
    ("base.xtval_nonzero.load_access_fault", "true");
    ("base.xtval_nonzero.load_page_fault", "true");
    ("base.xtval_nonzero.load_guest_page_fault", "true");
    ("base.xtval_nonzero.samo_address_misaligned", "true");
    ("base.xtval_nonzero.samo_access_fault", "true");
    ("base.xtval_nonzero.samo_page_fault", "true");
    ("base.xtval_nonzero.samo_guest_page_fault", "true");
    ("base.xtval_nonzero.fetch_address_misaligned", "true");
    ("base.xtval_nonzero.fetch_access_fault", "true");
    ("base.xtval_nonzero.fetch_page_fault", "true");
    ("base.xtval_nonzero.fetch_guest_page_fault", "true");
    ("base.xtval_nonzero.hardware_error", "true");
    ("base.xtval_nonzero.reserved_exceptions", "false");
    ("base.reserved_behavior.amocas_odd_register", "AMOCAS_Illegal");
    ("base.reserved_behavior.fcsr_rm", "Fcsr_RM_Illegal");
    ("base.reserved_behavior.pmpcfg_write_only", "PMP_ClearPermissions");
    ("base.reserved_behavior.xenvcfg_cbie", "Xenvcfg_ClearPermissions");
    ("base.reserved_behavior.xtvec_mode", "Xtvec_Ignore");
    ("base.reserved_behavior.illegal_privilege", "IllegalPriv_Lowest");
    ("base.reserved_behavior.rv32zdinx_odd_register", "Zdinx_Illegal");
    ("base.mstatus.fs_legal_states", "ExtContext_FourState");
    ("base.mstatus.vs_legal_states", "ExtContext_FourState");
    ("base.envcfg.menvcfg_legal_cbie", "CBIE_AllowFlushAndInval");
    ("base.envcfg.senvcfg_legal_cbie", "CBIE_AllowFlushAndInval");
    ("base.envcfg.henvcfg_legal_cbie", "CBIE_AllowFlushAndInval");
    ("base.privileged_isa_version", "Privileged_ISA_1_13");
    ("memory.physaddr_bits", "56");
    ("memory.asidlen", "16");
    ("memory.vmidlen", "14");
    ("memory.pmp.grain", "0");
    ("memory.pmp.count", "16");
    ("memory.pmp.usable_count", "16");
    ("memory.pmp.tor_supported", "true");
    ("memory.pmp.na4_supported", "true");
    ("memory.pmp.napot_supported", "true");
    ("memory.misaligned.exceptions.lrsc.Some", "AccessFault");
    ("memory.misaligned.order_decreasing", "false");
    ("memory.misaligned.default_allowed_within_exp", "0");
    ("memory.misaligned.byte_by_byte", "false");
    ("memory.dtb_address", "0x1000");
    ("memory.regions.0.base", "0x1000");
    ("memory.regions.0.size", "0x1000");
    ("memory.regions.0.attributes.mem_type", "IOMemory");
    ("memory.regions.0.attributes.cacheable", "true");
    ("memory.regions.0.attributes.coherent", "false");
    ("memory.regions.0.attributes.executable", "false");
    ("memory.regions.0.attributes.readable", "true");
    ("memory.regions.0.attributes.writable", "false");
    ("memory.regions.0.attributes.read_idempotent", "true");
    ("memory.regions.0.attributes.write_idempotent", "true");
    ("memory.regions.0.attributes.misaligned_exceptions.amo", "AccessFault");
    ("memory.regions.0.attributes.misaligned_exceptions.lrsc", "AccessFault");
    ("memory.regions.0.attributes.atomic_support", "AMONone");
    ("memory.regions.0.attributes.misaligned_atomicity_granule_size_exp", "0");
    ("memory.regions.0.attributes.vector_misaligned_atomicity_granule_size_exp", "0");
    ("memory.regions.0.attributes.reservability", "RsrvNone");
    ("memory.regions.0.attributes.supports_cbo_zero", "false");
    ("memory.regions.0.attributes.supports_pte_read", "false");
    ("memory.regions.0.attributes.supports_pte_write", "false");
    ("memory.regions.0.include_in_device_tree", "false");
    ("memory.regions.1.base", "0x2000000");
    ("memory.regions.1.size", "0x10000000");
    ("memory.regions.1.attributes.mem_type", "IOMemory");
    ("memory.regions.1.attributes.cacheable", "false");
    ("memory.regions.1.attributes.coherent", "true");
    ("memory.regions.1.attributes.executable", "false");
    ("memory.regions.1.attributes.readable", "true");
    ("memory.regions.1.attributes.writable", "true");
    ("memory.regions.1.attributes.read_idempotent", "false");
    ("memory.regions.1.attributes.write_idempotent", "false");
    ("memory.regions.1.attributes.misaligned_exceptions.amo", "AccessFault");
    ("memory.regions.1.attributes.misaligned_exceptions.lrsc", "AccessFault");
    ("memory.regions.1.attributes.atomic_support", "AMONone");
    ("memory.regions.1.attributes.misaligned_atomicity_granule_size_exp", "0");
    ("memory.regions.1.attributes.vector_misaligned_atomicity_granule_size_exp", "0");
    ("memory.regions.1.attributes.reservability", "RsrvNone");
    ("memory.regions.1.attributes.supports_cbo_zero", "false");
    ("memory.regions.1.attributes.supports_pte_read", "false");
    ("memory.regions.1.attributes.supports_pte_write", "false");
    ("memory.regions.1.include_in_device_tree", "false");
    ("memory.regions.2.base", "0x80000000");
    ("memory.regions.2.size", "0x80000000");
    ("memory.regions.2.attributes.mem_type", "MainMemory");
    ("memory.regions.2.attributes.cacheable", "true");
    ("memory.regions.2.attributes.coherent", "true");
    ("memory.regions.2.attributes.executable", "true");
    ("memory.regions.2.attributes.readable", "true");
    ("memory.regions.2.attributes.writable", "true");
    ("memory.regions.2.attributes.read_idempotent", "true");
    ("memory.regions.2.attributes.write_idempotent", "true");
    ("memory.regions.2.attributes.misaligned_exceptions.amo", "AccessFault");
    ("memory.regions.2.attributes.misaligned_exceptions.lrsc", "AccessFault");
    ("memory.regions.2.attributes.atomic_support", "AMOCASQ");
    ("memory.regions.2.attributes.misaligned_atomicity_granule_size_exp", "4");
    ("memory.regions.2.attributes.vector_misaligned_atomicity_granule_size_exp", "4");
    ("memory.regions.2.attributes.reservability", "RsrvEventual");
    ("memory.regions.2.attributes.supports_cbo_zero", "true");
    ("memory.regions.2.attributes.supports_pte_read", "true");
    ("memory.regions.2.attributes.supports_pte_write", "true");
    ("memory.regions.2.include_in_device_tree", "true");
    ("platform.vendorid", "0");
    ("platform.archid", "0");
    ("platform.impid", "0");
    ("platform.hartid", "0");
    ("platform.cache_block_size_exp", "6");
    ("platform.reservation.reservation_set_size_exp", "3");
    ("platform.reservation.require_exact_reservation_addr", "false");
    ("platform.reservation.invalidate_on_same_hart_store", "false");
    ("platform.reservation.invalidate_on_xret", "false");
    ("platform.interrupts.machine.software.supported", "true");
    ("platform.interrupts.machine.external.supported", "true");
    ("platform.interrupts.machine.timer.supported", "true");
    ("platform.clint.supported", "true");
    ("platform.clint.base", "33554432");
    ("platform.clint.size", "49152");
    ("platform.simple_interrupt_generator.supported", "true");
    ("platform.simple_interrupt_generator.base", "201326592");
    ("platform.clock_frequency", "1000000000");
    ("platform.instructions_per_tick", "2");
    ("platform.wfi_is_nop", "false");
    ("platform.wfi_available_to_user_mode", "false");
    ("platform.max_time_to_wait", "10");
    ("platform.event_selectors.0.event", "EV_FENCE");
    ("platform.event_selectors.0.selector", "0x1");
    ("platform.event_selectors.1.event", "EV_MISALIGNED_LOAD_EXCEPTION");
    ("platform.event_selectors.1.selector", "0x2");
    ("platform.event_selectors.2.event", "EV_MISALIGNED_STORE_EXCEPTION");
    ("platform.event_selectors.2.selector", "0x3");
    ("extensions.M.supported", "true");
    ("extensions.M.mutable_misa", "true");
    ("extensions.A.supported", "true");
    ("extensions.A.mutable_misa", "true");
    ("extensions.F.supported", "true");
    ("extensions.F.mutable_misa", "true");
    ("extensions.F.fflags_dirty_policy", "Fflags_Dirty_Precise");
    ("extensions.D.supported", "true");
    ("extensions.D.mutable_misa", "true");
    ("extensions.C.mutable_misa", "true");
    ("extensions.V.support_level", "Full");
    ("extensions.V.mutable_misa", "true");
    ("extensions.V.vlen_exp", "7");
    ("extensions.V.elen_exp", "6");
    ("extensions.V.reserved_behavior.illegal_vtype", "IllegalVtype_SetVill");
    ("extensions.V.reserved_behavior.vstart_out_of_bounds", "Vstart_Illegal");
    ("extensions.V.vl_use_ceil", "false");
    ("extensions.V.max_index_eew_exp", "6");
    ("extensions.V.vstart.zero_required.arith", "true");
    ("extensions.V.vstart.zero_required.scalar_move", "true");
    ("extensions.B.supported", "true");
    ("extensions.B.mutable_misa", "true");
    ("extensions.S.supported", "true");
    ("extensions.S.mutable_misa", "true");
    ("extensions.S.interrupts.software.supported", "true");
    ("extensions.S.interrupts.external.supported", "true");
    ("extensions.S.interrupts.timer.supported", "true");
    ("extensions.U.supported", "true");
    ("extensions.U.mutable_misa", "true");
    ("extensions.H.supported", "true");
    ("extensions.H.mutable_misa", "true");
    ("extensions.H.geilen", "63");
    ("extensions.H.hedeleg_zero_writable", "true");
    ("extensions.H.implicit_vs_pte_access_sets_gstage_d", "false");
    ("extensions.H.transformed_instruction.load_address_misaligned", "true");
    ("extensions.H.transformed_instruction.load_access_fault", "true");
    ("extensions.H.transformed_instruction.load_page_fault", "true");
    ("extensions.H.transformed_instruction.load_guest_page_fault", "true");
    ("extensions.H.transformed_instruction.samo_address_misaligned", "true");
    ("extensions.H.transformed_instruction.samo_access_fault", "true");
    ("extensions.H.transformed_instruction.samo_page_fault", "true");
    ("extensions.H.transformed_instruction.samo_guest_page_fault", "true");
    ("extensions.H.guest_page_fault_writes_htval", "true");
    ("extensions.H.hgatp_modes.Sv32x4", "false");
    ("extensions.H.hgatp_modes.Sv39x4", "true");
    ("extensions.H.hgatp_modes.Sv48x4", "true");
    ("extensions.H.hgatp_modes.Sv57x4", "true");
    ("extensions.H.vsatp_modes.Sv32", "false");
    ("extensions.H.vsatp_modes.Sv39", "true");
    ("extensions.H.vsatp_modes.Sv48", "true");
    ("extensions.H.vsatp_modes.Sv57", "true");
    ("extensions.Zibi.supported", "false");
    ("extensions.Zic64b.supported", "true");
    ("extensions.Zicbom.supported", "true");
    ("extensions.Zicbop.supported", "true");
    ("extensions.Zicboz.supported", "true");
    ("extensions.Ziccamoa.supported", "true");
    ("extensions.Ziccamoc.supported", "true");
    ("extensions.Ziccif.supported", "true");
    ("extensions.Zicclsm.supported", "true");
    ("extensions.Ziccrse.supported", "true");
    ("extensions.Zicfilp.supported", "false");
    ("extensions.Zicfiss.supported", "false");
    ("extensions.Zicond.supported", "true");
    ("extensions.Zicntr.supported", "false");
    ("extensions.Zicsr.supported", "true");
    ("extensions.Zifencei.supported", "true");
    ("extensions.Zihintntl.supported", "false");
    ("extensions.Zihintpause.supported", "false");
    ("extensions.Zihpm.supported", "false");
    ("extensions.Zilx.supported", "false");
    ("extensions.Zimop.supported", "true");
    ("extensions.Zmmul.supported", "false");
    ("extensions.Zaamo.supported", "false");
    ("extensions.Zabha.supported", "false");
    ("extensions.Zacas.supported", "false");
    ("extensions.Zalrsc.supported", "false");
    ("extensions.Zama16b.supported", "true");
    ("extensions.Zawrs.supported", "false");
    ("extensions.Zawrs.nto.is_nop", "false");
    ("extensions.Zawrs.sto.is_nop", "false");
    ("extensions.Zfa.supported", "true");
    ("extensions.Zfbfmin.supported", "false");
    ("extensions.Zfh.supported", "true");
    ("extensions.Zfhmin.supported", "true");
    ("extensions.Zfinx.supported", "false");
    ("extensions.Zdinx.supported", "false");
    ("extensions.Zca.supported", "true");
    ("extensions.Zcf.supported", "false");
    ("extensions.Zcd.supported", "true");
    ("extensions.Zcb.supported", "true");
    ("extensions.Zcmop.supported", "true");
    ("extensions.Zcmp.supported", "true");
    ("extensions.Zcmt.supported", "true");
    ("extensions.Smrnmi.supported", "true");
    ("extensions.Zba.supported", "false");
    ("extensions.Zbb.supported", "false");
    ("extensions.Zbs.supported", "false");
    ("extensions.Zbc.supported", "true");
    ("extensions.Zbkb.supported", "true");
    ("extensions.Zbkc.supported", "true");
    ("extensions.Zbkx.supported", "true");
    ("extensions.Zknd.supported", "true");
    ("extensions.Zkne.supported", "true");
    ("extensions.Zknh.supported", "true");
    ("extensions.Zkr.supported", "true");
    ("extensions.Zkr.sseed_reset_value", "false");
    ("extensions.Zkr.useed_reset_value", "false");
    ("extensions.Zkr.sseed_read_only_zero", "false");
    ("extensions.Zkr.useed_read_only_zero", "false");
    ("extensions.Zksed.supported", "true");
    ("extensions.Zksh.supported", "true");
    ("extensions.Zkt.supported", "true");
    ("extensions.Zhinx.supported", "false");
    ("extensions.Zhinxmin.supported", "false");
    ("extensions.Zvabd.supported", "false");
    ("extensions.Zvfbfmin.supported", "false");
    ("extensions.Zvfbfwma.supported", "false");
    ("extensions.Zvfh.supported", "true");
    ("extensions.Zvfhmin.supported", "true");
    ("extensions.Zvbb.supported", "true");
    ("extensions.Zvbc.supported", "true");
    ("extensions.Zvkb.supported", "false");
    ("extensions.Zvkg.supported", "false");
    ("extensions.Zvkned.supported", "false");
    ("extensions.Zvknha.supported", "false");
    ("extensions.Zvknhb.supported", "false");
    ("extensions.Zvksed.supported", "false");
    ("extensions.Zvksh.supported", "false");
    ("extensions.Zvkt.supported", "false");
    ("extensions.Ssccptr.supported", "true");
    ("extensions.Sdtrig.supported", "false");
    ("extensions.Sdtrig.num_triggers", "8");
    ("extensions.Sdtrig.breakpoint_reentrancy", "Use_interrupt_enables");
    ("extensions.Sdtrig.tcontrol.supported", "false");
    ("extensions.Sdtrig.mcontext.supported", "true");
    ("extensions.Sdtrig.hcontext.supported", "true");
    ("extensions.Sdtrig.hcontext.width", "14");
    ("extensions.Sdtrig.scontext.supported", "true");
    ("extensions.Sdtrig.scontext.width", "32");
    ("extensions.Sdtrig.triggers.0.mcontrol6.maskmax6", "63");
    ("extensions.Sdtrig.triggers.0.mcontrol6.address_select_matches_all_addresses", "true");
    ("extensions.Sdtrig.triggers.0.mcontrol6.supported_address_access_sizes.bits8", "true");
    ("extensions.Sdtrig.triggers.0.mcontrol6.supported_address_access_sizes.bits16", "true");
    ("extensions.Sdtrig.triggers.0.mcontrol6.supported_address_access_sizes.bits32", "true");
    ("extensions.Sdtrig.triggers.0.mcontrol6.supported_address_access_sizes.bits48", "true");
    ("extensions.Sdtrig.triggers.0.mcontrol6.supported_address_access_sizes.bits64", "true");
    ("extensions.Sdtrig.triggers.0.mcontrol6.supported_address_access_sizes.bits128", "true");
    ("extensions.Sdtrig.triggers.0.mcontrol6.supported_data_access_sizes.bits8", "true");
    ("extensions.Sdtrig.triggers.0.mcontrol6.supported_data_access_sizes.bits16", "true");
    ("extensions.Sdtrig.triggers.0.mcontrol6.supported_data_access_sizes.bits32", "true");
    ("extensions.Sdtrig.triggers.0.mcontrol6.supported_data_access_sizes.bits48", "true");
    ("extensions.Sdtrig.triggers.0.mcontrol6.supported_data_access_sizes.bits64", "true");
    ("extensions.Sdtrig.triggers.0.mcontrol6.allowed_modes.m", "true");
    ("extensions.Sdtrig.triggers.0.mcontrol6.allowed_modes.s", "true");
    ("extensions.Sdtrig.triggers.0.mcontrol6.allowed_modes.u", "true");
    ("extensions.Sdtrig.triggers.0.mcontrol6.allowed_modes.vs", "true");
    ("extensions.Sdtrig.triggers.0.mcontrol6.allowed_modes.vu", "true");
    ("extensions.Sdtrig.triggers.0.mcontrol6.allowed_accesses", "Allow_All");
    ("extensions.Sdtrig.triggers.0.mcontrol6.allow_chain", "true");
    ("extensions.Sdtrig.triggers.0.mcontrol6.textra_cfg.Some.mhselect.mcontext_match", "true");
    ("extensions.Sdtrig.triggers.0.mcontrol6.textra_cfg.Some.mhselect.vmid_match", "true");
    ("extensions.Sdtrig.triggers.0.mcontrol6.textra_cfg.Some.sselect.scontext_match", "true");
    ("extensions.Sdtrig.triggers.0.mcontrol6.textra_cfg.Some.sselect.asid_match", "true");
    ("extensions.Sdtrig.triggers.0.mcontrol6.tselects.0", "0");
    ("extensions.Sdtrig.triggers.0.mcontrol6.tselects.1", "1");
    ("extensions.Sdtrig.triggers.0.mcontrol6.tselects.2", "2");
    ("extensions.Sdtrig.triggers.0.mcontrol6.tselects.3", "3");
    ("extensions.Sdtrig.triggers.0.mcontrol6.tselects.4", "4");
    ("extensions.Sdtrig.triggers.0.mcontrol6.tselects.5", "5");
    ("extensions.Sdtrig.triggers.0.mcontrol6.tselects.6", "6");
    ("extensions.Sdtrig.triggers.0.mcontrol6.tselects.7", "7");
    ("extensions.Sdtrig.triggers.1.icount.count_is_hardwired_one", "false");
    ("extensions.Sdtrig.triggers.1.icount.self_write_sets_pending", "true");
    ("extensions.Sdtrig.triggers.1.icount.allowed_modes.m", "true");
    ("extensions.Sdtrig.triggers.1.icount.allowed_modes.s", "true");
    ("extensions.Sdtrig.triggers.1.icount.allowed_modes.u", "true");
    ("extensions.Sdtrig.triggers.1.icount.allowed_modes.vs", "true");
    ("extensions.Sdtrig.triggers.1.icount.allowed_modes.vu", "true");
    ("extensions.Sdtrig.triggers.1.icount.textra_cfg.Some.mhselect.mcontext_match", "true");
    ("extensions.Sdtrig.triggers.1.icount.textra_cfg.Some.mhselect.vmid_match", "true");
    ("extensions.Sdtrig.triggers.1.icount.textra_cfg.Some.sselect.scontext_match", "true");
    ("extensions.Sdtrig.triggers.1.icount.textra_cfg.Some.sselect.asid_match", "true");
    ("extensions.Sdtrig.triggers.1.icount.tselects.0", "0");
    ("extensions.Sdtrig.triggers.1.icount.tselects.1", "1");
    ("extensions.Sdtrig.triggers.1.icount.tselects.2", "2");
    ("extensions.Sdtrig.triggers.1.icount.tselects.3", "3");
    ("extensions.Sdtrig.triggers.1.icount.tselects.4", "4");
    ("extensions.Sdtrig.triggers.1.icount.tselects.5", "5");
    ("extensions.Sdtrig.triggers.1.icount.tselects.6", "6");
    ("extensions.Sdtrig.triggers.1.icount.tselects.7", "7");
    ("extensions.Sdtrig.triggers.2.itrigger.supported_interrupts", "0x0000000000003eee");
    ("extensions.Sdtrig.triggers.2.itrigger.allowed_modes.m", "true");
    ("extensions.Sdtrig.triggers.2.itrigger.allowed_modes.s", "true");
    ("extensions.Sdtrig.triggers.2.itrigger.allowed_modes.u", "true");
    ("extensions.Sdtrig.triggers.2.itrigger.allowed_modes.vs", "true");
    ("extensions.Sdtrig.triggers.2.itrigger.allowed_modes.vu", "true");
    ("extensions.Sdtrig.triggers.2.itrigger.textra_cfg.Some.mhselect.mcontext_match", "true");
    ("extensions.Sdtrig.triggers.2.itrigger.textra_cfg.Some.mhselect.vmid_match", "true");
    ("extensions.Sdtrig.triggers.2.itrigger.textra_cfg.Some.sselect.scontext_match", "true");
    ("extensions.Sdtrig.triggers.2.itrigger.textra_cfg.Some.sselect.asid_match", "true");
    ("extensions.Sdtrig.triggers.2.itrigger.tselects.0", "0");
    ("extensions.Sdtrig.triggers.2.itrigger.tselects.1", "1");
    ("extensions.Sdtrig.triggers.2.itrigger.tselects.2", "2");
    ("extensions.Sdtrig.triggers.2.itrigger.tselects.3", "3");
    ("extensions.Sdtrig.triggers.2.itrigger.tselects.4", "4");
    ("extensions.Sdtrig.triggers.2.itrigger.tselects.5", "5");
    ("extensions.Sdtrig.triggers.2.itrigger.tselects.6", "6");
    ("extensions.Sdtrig.triggers.2.itrigger.tselects.7", "7");
    ("extensions.Sdtrig.triggers.3.etrigger.supported_exceptions", "0x0000000000fdbfff");
    ("extensions.Sdtrig.triggers.3.etrigger.allowed_modes.m", "true");
    ("extensions.Sdtrig.triggers.3.etrigger.allowed_modes.s", "true");
    ("extensions.Sdtrig.triggers.3.etrigger.allowed_modes.u", "true");
    ("extensions.Sdtrig.triggers.3.etrigger.allowed_modes.vs", "true");
    ("extensions.Sdtrig.triggers.3.etrigger.allowed_modes.vu", "true");
    ("extensions.Sdtrig.triggers.3.etrigger.textra_cfg.Some.mhselect.mcontext_match", "true");
    ("extensions.Sdtrig.triggers.3.etrigger.textra_cfg.Some.mhselect.vmid_match", "true");
    ("extensions.Sdtrig.triggers.3.etrigger.textra_cfg.Some.sselect.scontext_match", "true");
    ("extensions.Sdtrig.triggers.3.etrigger.textra_cfg.Some.sselect.asid_match", "true");
    ("extensions.Sdtrig.triggers.3.etrigger.tselects.0", "0");
    ("extensions.Sdtrig.triggers.3.etrigger.tselects.1", "1");
    ("extensions.Sdtrig.triggers.3.etrigger.tselects.2", "2");
    ("extensions.Sdtrig.triggers.3.etrigger.tselects.3", "3");
    ("extensions.Sdtrig.triggers.3.etrigger.tselects.4", "4");
    ("extensions.Sdtrig.triggers.3.etrigger.tselects.5", "5");
    ("extensions.Sdtrig.triggers.3.etrigger.tselects.6", "6");
    ("extensions.Sdtrig.triggers.3.etrigger.tselects.7", "7");
    ("extensions.Sdtrig.mcontrol6.max_chain_length", "4");
    ("extensions.Sdtrig.textra.supported", "true");
    ("extensions.Sdtrig.textra.mhvalue_len", "13");
    ("extensions.Sdtrig.textra.svalue_len", "32");
    ("extensions.Ssccfg.supported", "false");
    ("extensions.Sscofpmf.supported", "false");
    ("extensions.Sha.supported", "false");
    ("extensions.Shcounterenw.supported", "true");
    ("extensions.Sscounterenw.supported", "true");
    ("extensions.Shvsatpa.supported", "true");
    ("extensions.Shvstvala.supported", "true");
    ("extensions.Shvstvecd.supported", "true");
    ("extensions.Ssstrict.supported", "true");
    ("extensions.Sstc.supported", "false");
    ("extensions.Shgatpa.supported", "true");
    ("extensions.Shlcofideleg.supported", "false");
    ("extensions.Shtvala.supported", "true");
    ("extensions.Sstvala.supported", "true");
    ("extensions.Sstvecd.supported", "true");
    ("extensions.Svade.supported", "true");
    ("extensions.Svadu.supported", "true");
    ("extensions.Svinval.supported", "true");
    ("extensions.Svrsw60t59b.supported", "true");
    ("extensions.Svnapot.supported", "true");
    ("extensions.Svukte.supported", "true");
    ("extensions.Ssnpm.supported", "false");
    ("extensions.Ssnpm.supported_pmlen_7", "true");
    ("extensions.Ssnpm.supported_pmlen_16", "true");
    ("extensions.Smnpm.supported", "false");
    ("extensions.Smnpm.supported_pmlen_7", "true");
    ("extensions.Smnpm.supported_pmlen_16", "true");
    ("extensions.Smmpm.supported", "false");
    ("extensions.Smmpm.supported_pmlen_7", "true");
    ("extensions.Smmpm.supported_pmlen_16", "true");
    ("extensions.Smcdeleg.supported", "false");
    ("extensions.Smcntrpmf.supported", "false");
    ("extensions.Smdbltrp.supported", "false");
    ("extensions.Ssdbltrp.supported", "false");
    ("extensions.Svbare.supported", "true");
    ("extensions.Svbare.sfence_vma_illegal_if_svbare_only", "true");
    ("extensions.Sv32.supported", "false");
    ("extensions.Sv39.supported", "true");
    ("extensions.Sv48.supported", "true");
    ("extensions.Sv57.supported", "true");
    ("extensions.Stateen.Smstateen.supported", "false");
    ("extensions.Stateen.Ssstateen.supported", "false");
    ("extensions.Stateen.mstateen0.SE0", "CSRBit_Writable");
    ("extensions.Stateen.mstateen0.ENVCFG", "CSRBit_Writable");
    ("extensions.Stateen.mstateen0.CSRIND", "CSRBit_Writable");
    ("extensions.Stateen.mstateen0.CONTEXT", "CSRBit_Writable");
    ("extensions.Stateen.mstateen0.P1P13", "CSRBit_ReadOnlyZero");
    ("extensions.Stateen.mstateen0.SRMCFG", "CSRBit_Writable");
    ("extensions.Stateen.mstateen0.FCSR", "CSRBit_ReadOnlyZero");
    ("extensions.Stateen.mstateen0.C", "CSRBit_ReadOnlyZero");
    ("extensions.Stateen.mstateen1.SE1", "CSRBit_Writable");
    ("extensions.Stateen.mstateen2.SE2", "CSRBit_Writable");
    ("extensions.Stateen.mstateen3.SE3", "CSRBit_Writable");
    ("extensions.Stateen.hstateen0.ENVCFG", "CSRBit_Writable");
    ("extensions.Stateen.hstateen0.CSRIND", "CSRBit_Writable");
    ("extensions.Stateen.hstateen0.CONTEXT", "CSRBit_Writable");
    ("extensions.Stateen.hstateen0.FCSR", "CSRBit_ReadOnlyZero");
    ("extensions.Stateen.hstateen0.C", "CSRBit_ReadOnlyZero");
    ("extensions.Stateen.sstateen0.FCSR", "CSRBit_ReadOnlyZero");
    ("extensions.Stateen.sstateen0.C", "CSRBit_ReadOnlyZero");
    ("extensions.Ssqosid.supported", "false");
    ("extensions.Ssqosid.rcid_length", "12");
    ("extensions.Ssqosid.mcid_length", "12");
    ("extensions.Svpbmt.supported", "true");
    ("extensions.Svvptc.supported", "true");
    ("extensions.Sscsrind.supported", "false");
    ("extensions.Sscsrind.siselectlen", "12");
    ("extensions.Smcsrind.supported", "false");
    ("extensions.Smcsrind.miselectlen", "12") ]

let config_pin loc whole key =
  let path = String.concat "." key in
  match List.assoc_opt path config_pins with
  | None -> err loc ("unknown config path in pin table: " ^ path); "0"
  | Some v ->
      (match exp_typ whole with
       | Some (Typ_aux (Typ_id id, _)) ->
           (match string_of_id id with
            | "bool" -> v
            | "int" | "nat" | "atom" -> v ^ "i128"
            | t -> rust_type_ident t ^ "::" ^ rust_ident v)
       | Some (Typ_aux (Typ_app (id, _), _)) ->
           (match string_of_id id with
            | "range" | "int" | "atom" -> v ^ "i128"
            | "bits" | "bitvector" -> v
            | _ -> v)
       | _ -> v)

let misa_rebuild =
  "Misa { bits: (((enables.cur.c as u64).wrapping_shl(2)) | ((enables.cur.f as u64).wrapping_shl(5)) | ((enables.cur.d as u64).wrapping_shl(3)) | ((enables.cur.m as u64).wrapping_shl(12)) | ((enables.cur.a as u64).wrapping_shl(0)) | ((enables.cur.s as u64).wrapping_shl(18)) | ((enables.cur.u as u64).wrapping_shl(20)) | ((enables.cur.h as u64).wrapping_shl(7)) | ((enables.cur.v as u64).wrapping_shl(21)) | ((enables.cur.b as u64).wrapping_shl(1)) | (1u64.wrapping_shl(8))) }"

(* Register cut: reads from the SysState snapshot threaded as __ctx.
   Without a snapshot (decode slice) cur_privilege pins to Machine and
   misa rebuilds from Enables, as in P1; any other register read
   without a snapshot is a lint error. *)
let reg_read loc name =
  match name with
  | "cur_privilege" ->
      if !cur_has_ctx then "priv_to_sail(__ctx.priv_)"
      else "Privilege::Machine"
  | "misa" -> if !cur_has_ctx then "__ctx.misa" else misa_rebuild
  | "PC" -> "__ctx.pc"
  | "nextPC" -> "__ctx.next_pc"
  | "written_event_index" | "written_trigger_index" -> "None"
  | "sig_msip" -> "((__ctx.platform_pending.wrapping_shr(3)) & 1) as u8"
  | "sig_meip" -> "((__ctx.platform_pending.wrapping_shr(11)) & 1) as u8"
  | "sig_seip" -> "((__ctx.platform_pending.wrapping_shr(9)) & 1) as u8"
  | "sig_ssip" -> "((__ctx.platform_pending.wrapping_shr(1)) & 1) as u8"
  | "sig_hgeip" -> "__ctx.guest_external"
  | "msip" -> "((__ctx.platform_pending.wrapping_shr(3)) & 1) as u32"
  | "htif_tohost" | "htif_exit_code" | "pc_reset_address" -> "0"
  | "htif_done" -> "false"
  | "htif_cmd_write" | "htif_payload_writes" -> "0"
  | "htif_tohost_base" -> "None"
  | _ when List.mem name sysstate_fields ->
      if not !cur_has_ctx then
        err loc ("register read without SysState snapshot: " ^ name);
      "__ctx." ^ rust_ident name
  | _ -> err loc ("register read excluded: " ^ name); "0"

let reg_lvalue loc name =
  match name with
  | "PC" -> "__ctx.pc"
  | "nextPC" -> "__ctx.next_pc"
  | _ when List.mem name sysstate_fields -> "__ctx." ^ rust_ident name
  | _ -> err loc ("register write excluded: " ^ name); "_"

let rec exp_rust e =
  let E_aux (aux, (loc, _)) = e in
  match aux with
  | E_id id ->
      let s = string_of_id id in
      if Hashtbl.mem register_names s then reg_read loc s
      else (match s with
       | "xlen" -> "enables.xlen"
       | "log2_xlen" -> "(if enables.xlen == 32 { 5i128 } else { 6i128 })"
       | "xlen_bytes" -> "(if enables.xlen == 32 { 4i128 } else { 8i128 })"
       | "base_E_enabled" -> "false"
       | "max_index_eew_exp" -> "6i128"
       | "configured_triggers" -> "0"
       | "max_num_triggers" -> "128i128"
       | _ -> (match Hashtbl.find_opt outcome_ctor s with
               | Some k -> k
               | None -> (match Hashtbl.find_opt ctor_type s with
                          | Some "option" -> rust_ident s
                          | Some t -> rust_type_ident t ^ "::" ^ rust_ident s
                          | None -> rust_ident s)))
  | E_lit lit ->
      let s = lit_rust loc lit in
      (* A bare hex/bin literal above i32 range in a context with
         no expected type (e.g. match arms cast afterwards, the
         fli.d constant table) falls back to i32 and is a
         literal-out-of-range error. Suffix such literals with
         their Sail bits width; smaller literals keep relying on
         inference, as before. *)
      let exceeds_i32 =
        let digits base =
          let d = String.sub s 2 (String.length s - 2) in
          let rec strip i =
            if i < String.length d && d.[i] = '0' then strip (i + 1)
            else String.sub d i (String.length d - i) in
          let d = strip 0 in
          if base = 16 then
            String.length d > 8
            || (String.length d = 8 && d.[0] > '7')
          else
            String.length d > 31
        in
        (String.length s > 2 && String.sub s 0 2 = "0x" && digits 16)
        || (String.length s > 2 && String.sub s 0 2 = "0b" && digits 2)
      in
      if exceeds_i32 then
        s ^ (match Option.bind (exp_typ e) typ_width with
             | Some w -> bits_rust w
             | None -> "u64")
      else s
  | E_typ (_, e) -> exp_rust e
  | E_tuple es -> "(" ^ String.concat ", " (List.map exp_rust es) ^ ")"
  | E_vector es ->
      (match Option.bind (exp_typ e) typ_width with
       | Some w ->
           (* Bitvector literal: fold high-to-low. *)
           let parts = List.map exp_rust es in
           let folded = List.fold_left (fun acc x ->
             Printf.sprintf "(((%s) << 1) | ((%s) as u128))" acc x)
             "0u128" parts in
           Printf.sprintf "((%s) as %s)" folded (bits_rust w)
       | None ->
           "[" ^ String.concat ", " (List.map exp_rust (List.rev es)) ^ "]")
  | E_field (e, id) -> Printf.sprintf "(%s).%s" (exp_rust e) (rust_ident (string_of_id id))
  | E_struct (_, fexps) ->
      (* struct name from result type annotation *)
      let name = match exp_typ e with Some (Typ_aux (Typ_id id, _)) -> rust_type_ident (string_of_id id) | _ -> (err loc "anonymous struct literal"; "UnknownStruct") in
      name ^ " { " ^ String.concat ", " (List.map (fun (FE_aux (FE_fexp (id, fe), _)) ->
        (* Backend convention: `delta = ctx` in an effect struct is
           the threaded post-state snapshot, not the input. *)
        let v = match (string_of_id id, fe) with
          | "delta", E_aux (E_id cid, _) when string_of_id cid = "ctx" && !cur_has_ctx -> "__ctx"
          | _ -> exp_rust fe in
        rust_ident (string_of_id id) ^ ": " ^ v) fexps) ^ " }"
  | E_if (c, t, f) ->
      (match Option.bind (exp_typ e) typ_width with
       | Some w ->
           Printf.sprintf "(if %s { (%s) as %s } else { (%s) as %s })"
             (exp_rust c) (exp_rust t) (bits_rust w)
             (exp_rust f) (bits_rust w)
       | None ->
           Printf.sprintf "(if %s { %s } else { %s })"
             (exp_rust c) (exp_rust t) (exp_rust f))
  | E_match (scrut, pexps) ->
      let has_concat = List.exists (fun (Pat_aux (pe, _)) ->
        match pe with
        | Pat_exp (P_aux (P_vector_concat _, _), _)
        | Pat_when (P_aux (P_vector_concat _, _), _, _) -> true
        | _ -> false) pexps in
      if not has_concat then
        "match " ^ exp_rust scrut ^ " { "
        ^ String.concat " " (List.map (fun (Pat_aux (pe, _)) -> match pe with
              | Pat_exp (p, body) -> pat_rust p ^ " => { " ^ exp_rust body ^ " }"
              | Pat_when (p, guard, body) -> pat_rust p ^ " if " ^ exp_rust guard ^ " => { " ^ exp_rust body ^ " }") pexps)
        ^ " _ => panic!(\"non-exhaustive match\") }"
      else
        let w = match exp_typ scrut with
          | Some t -> Option.value (typ_width t) ~default:32
          | None -> 32 in
        let arm (Pat_aux (pe, _)) =
          let (p, guard, body) = match pe with
            | Pat_exp (p, body) -> (p, None, body)
            | Pat_when (p, g, body) -> (p, Some g, body) in
          let guarded body_str = match guard with
            | Some g -> Printf.sprintf "if %s { %s } else { __fallthrough() }"
                          (exp_rust g) body_str
            | None -> body_str in
          match p with
          | P_aux (P_vector_concat segs, _) ->
              let (pre, conds, post) = concat_pat "__scrut" w segs in
              let cond_str = if conds = [] then "true"
                             else String.concat " && " conds in
              Printf.sprintf "{ %s if %s { %s %s } else { __fallthrough() } }"
                (String.concat " " pre) cond_str
                (String.concat " " post) (guarded (exp_rust body))
          | P_aux (P_wild, _) -> "{ " ^ guarded (exp_rust body) ^ " }"
          | P_aux (P_id id, _) when not (Hashtbl.mem ctor_type (string_of_id id)) ->
              Printf.sprintf "{ let %s = __scrut; %s }"
                (rust_ident (string_of_id id)) (guarded (exp_rust body))
          | P_aux (P_lit lit, (lloc, _)) ->
              Printf.sprintf "{ if __scrut == %s { %s } else { __fallthrough() } }"
                (lit_rust lloc lit) (guarded (exp_rust body))
          | _ -> err loc "non-concat arm in concat match"; "{ __fallthrough() }"
        in
        let marker = "__fallthrough()" in
        let rec replace s replacement =
          match String.index_opt s '_' with
          | None -> s
          | Some i ->
              if String.length s >= i + String.length marker
                 && String.sub s i (String.length marker) = marker
              then String.sub s 0 i ^ replacement
                   ^ replace (String.sub s (i + String.length marker)
                       (String.length s - i - String.length marker)) replacement
              else String.sub s 0 (i + 1)
                   ^ replace (String.sub s (i + 1) (String.length s - i - 1)) replacement
        in
        let rec build = function
          | [] -> "panic!(\"non-exhaustive concat match\")"
          | a :: rest -> replace (arm a) ("{ " ^ build rest ^ " }")
        in
        Printf.sprintf "{ let __scrut = %s; %s }" (exp_rust scrut) (build pexps)
  | E_let (p, v, body) ->
      let ann = match (p, exp_typ v) with
        | P_aux (P_id _, _), Some t -> ": " ^ rust_typ loc t
        | _ -> "" in
      Printf.sprintf "{ let %s%s = %s; %s }" (pat_rust p) ann (exp_rust v) (exp_rust body)
  | E_block es ->
      (match List.rev es with
       | [] -> "()"
       | last :: rest -> "{ " ^ String.concat " " (List.map (fun s -> stmt_rust s ^ ";") (List.rev rest)) ^ " " ^ exp_rust last ^ " }")
  | E_assign (lexp, v) -> assign_rust loc lexp v
  | E_var (lexp, v, body) ->
      (match lexp with
       | LE_aux (LE_id id, _) ->
           let ann = match exp_typ v with Some t -> ": " ^ rust_typ loc t | None -> "" in
           Printf.sprintf "{ let mut %s%s = %s; %s }" (rust_ident (string_of_id id)) ann (exp_rust v) (exp_rust body)
       | LE_aux (LE_typ (t, id), _) -> Printf.sprintf "{ let mut %s: %s = %s; %s }" (rust_ident (string_of_id id)) (rust_typ loc t) (exp_rust v) (exp_rust body)
       | _ -> err loc "unsupported var lexp"; "()")
  | E_for (id, lo, hi, step, order, body) ->
      let v = rust_ident (string_of_id id) in
      (match order with
       | Ord_aux (Ord_inc, _) ->
           Printf.sprintf
             "{ let mut %s: i128 = (%s) as i128; while %s <= ((%s) as i128) { %s; %s = %s.wrapping_add((%s) as i128); } }"
             v (exp_rust lo) v (exp_rust hi) (exp_rust body) v v (exp_rust step)
       | Ord_aux (Ord_dec, _) ->
           Printf.sprintf
             "{ let mut %s: i128 = (%s) as i128; while %s >= ((%s) as i128) { %s; if %s == ((%s) as i128) { break; } %s = %s.wrapping_sub((%s) as i128); } }"
             v (exp_rust lo) v (exp_rust hi) (exp_rust body) v (exp_rust hi) v v (exp_rust step))
  | E_return e ->
      if !cur_ret_tuple then "return (" ^ exp_rust e ^ ", __ctx)"
      else "return " ^ exp_rust e
  | E_assert (c, _) -> Printf.sprintf "{ assert!(%s); () }" (exp_rust c)
  | E_sizeof n -> (match nexp_const loc n with Some v -> string_of_int v | None -> "0")
  | E_app (id, args) -> app_rust loc e (string_of_id id) args
  | E_vector_append (a, b) -> app_rust loc e "append_bits" [ a; b ]
  | E_list _ -> "0"
  | E_cons _ -> "0"
  | E_throw _ -> err loc "exception throw excluded"; "()"
  | E_try _ -> err loc "try excluded"; "()"
  | E_undef ->
      (* undefined_<bitfield> helpers: zero bits. Sail undefined is
         arbitrary; zero is the documented choice (PATCHES.md). *)
      (match exp_typ e with
       | Some (Typ_aux (Typ_id id, _)) ->
           (match string_of_id id with
            | "bool" -> "false" | "unit" -> "()"
            | "int" | "nat" | "atom" | "string" -> "0"
            | t -> rust_type_ident t ^ " { bits: 0 }")
       | Some (Typ_aux (Typ_app (id, _), _)) ->
           (match string_of_id id with
            | "option" -> "None" | _ -> "0")
       | _ -> "0")
  | E_ref id ->
      let s = string_of_id id in
      if Hashtbl.mem register_names s then reg_read loc s
      else (err loc ("ref read excluded: " ^ s); "()")
  | E_config key -> config_pin loc e key
  | E_exit _ -> err loc "exit excluded"; "()"
  | E_loop _ -> err loc "while/until loop not in subset yet"; "()"
  | E_struct_update (e, fexps) ->
      Printf.sprintf "{ let mut __s = %s; %s __s }" (exp_rust e)
        (String.concat " " (List.map (fun (FE_aux (FE_fexp (id, fe), _)) ->
           Printf.sprintf "__s.%s = %s;" (rust_ident (string_of_id id)) (exp_rust fe)) fexps))
  | E_internal_plet (p, v, body) -> Printf.sprintf "{ let %s = %s; %s }" (pat_rust p) (exp_rust v) (exp_rust body)
  | E_internal_return e ->
      if !cur_ret_tuple then "return (" ^ exp_rust e ^ ", __ctx)"
      else "return " ^ exp_rust e
  | E_internal_value _ -> err loc "internal value excluded"; "()"
  | E_internal_assume (_, e) -> exp_rust e
  | E_constraint _ -> "()"

and stmt_rust e =
  match e with
  | E_aux (E_assign _, _) | E_aux (E_for _, _) | E_aux (E_assert _, _) -> exp_rust e
  | _ -> exp_rust e

and lexp_typ (LE_aux (_, (_, tannot))) =
  match Type_check.destruct_tannot tannot with Some (_, t) -> Some t | None -> None

and lexp_rust = function
  | LE_aux (LE_id id, (loc, _)) ->
      let s = string_of_id id in
      if Hashtbl.mem register_names s then reg_lvalue loc s
      else rust_ident s
  | LE_aux (LE_typ (_, id), _) -> rust_ident (string_of_id id)
  | LE_aux (LE_field (le, id), _) -> lexp_rust le ^ "." ^ rust_ident (string_of_id id)
  | LE_aux (LE_vector (le, idx), _) -> Printf.sprintf "%s[%s as usize]" (lexp_rust le) (exp_rust idx)
  | LE_aux (LE_deref (E_aux (E_ref id, _)), (loc, _)) ->
      reg_lvalue loc (string_of_id id)
  | LE_aux (_, (loc, _)) -> err loc "unsupported lexp"; "_"

and assign_rust loc lexp v =
  match lexp with
  | LE_aux (LE_id id, _) when List.mem (string_of_id id) cut_registers ->
      Printf.sprintf "{ let _ = %s; () }" (exp_rust v)
  | LE_aux (LE_id id, _) when string_of_id id = "cur_privilege" ->
      Printf.sprintf "__ctx.priv_ = sail_to_priv(%s)" (exp_rust v)
  | LE_aux (LE_vector_range (le, hi, lo), _) ->
      let base = lexp_rust le in
      let cast = match lexp_typ le with
        | Some t -> " as " ^ rust_typ loc t | None -> "" in
      Printf.sprintf "{ %s = (update_subrange_bits((%s) as u64, %s, %s, (%s) as u64)%s); () }"
        base base (exp_rust hi) (exp_rust lo) (exp_rust v) cast
  | LE_aux (LE_tuple les, _) ->
      Printf.sprintf "{ let __t = %s; %s () }" (exp_rust v)
        (String.concat " " (List.mapi (fun i le ->
           Printf.sprintf "%s = __t.%d;" (lexp_rust le) i) les))
  | LE_aux (LE_vector_concat les, _) ->
      let widths = List.map (fun le ->
        Option.bind (lexp_typ le) typ_width |> Option.value ~default:0) les in
      let total = List.fold_left ( + ) 0 widths in
      let shift = ref total in
      let parts = List.map2 (fun le w ->
        shift := !shift - w;
        let cast = match lexp_typ le with
          | Some t -> " as " ^ rust_typ loc t | None -> "" in
        Printf.sprintf "%s = (((__v.wrapping_shr(%d)) & %s)%s);"
          (lexp_rust le) !shift (mask w) cast) les widths in
      Printf.sprintf "{ let __v = (%s) as u128; %s () }"
        (exp_rust v) (String.concat " " parts)
  | LE_aux (LE_vector (LE_aux (LE_id id, _), idx), _)
    when string_of_id id = "pmpcfg_n" ->
      Printf.sprintf "__ctx.pmpcfg_n[%s as usize] = (%s).bits"
        (exp_rust idx) (exp_rust v)
  | LE_aux (LE_deref (E_aux (E_ref id, _)), _) ->
      assign_rust loc (LE_aux (LE_id id, (loc, Type_check.empty_tannot))) v
  | _ -> lexp_rust lexp ^ " = " ^ exp_rust v

and app_rust loc whole name args =
  let name = if String.starts_with ~prefix:"(operator " name then String.sub name 10 (String.length name - 11) else name in
  let is_cut =
    List.mem name [ "internal_error"; "reserved_behavior"; "dec_str";
                    "csr_name_map"; "sail_barrier"; "get_16_random_bits";
                    "external_interrupts_pending";
                    "supervisor_software_interrupt_pending";
                    "machine_software_interrupt_pending";
                    "guest_external_interrupts_pending" ]
    || String.ends_with ~suffix:"_callback" name in
  let a = if is_cut then [] else List.map exp_rust args in
  let bin op = match a with [ x; y ] -> Printf.sprintf "(%s %s %s)" x op y | _ -> err loc (name ^ " arity"); "()" in
  let meth m = match a with [ x; y ] -> Printf.sprintf "(%s).%s(%s)" x m y | _ -> err loc (name ^ " arity"); "()" in
  match name with
  | "add_vec" | "add_bits" | "+" -> meth "wrapping_add"
  | "add_bits_int" | "sub_bits_int" ->
      (* bits +/- int (fcvtmod_helper): truncate the int to the
         result width, then wrapping arithmetic in that width. *)
      (match a with
       | [ x; y ] ->
           let w = Option.bind (exp_typ whole) typ_width |> Option.value ~default:64 in
           let m = if name = "add_bits_int" then "wrapping_add" else "wrapping_sub" in
           Printf.sprintf "(%s).%s((%s) as %s)" x m y (bits_rust w)
       | _ -> err loc (name ^ " arity"); "()")
  | "sub_vec" | "sub_bits" -> meth "wrapping_sub"
  | "mul_vec" | "mul_bits" -> meth "wrapping_mul"
  | "and_vec" -> bin "&"
  | "or_vec" -> bin "|"
  | "xor_vec" -> bin "^"
  | "not_vec" -> (match a with [ x ] -> Printf.sprintf "(!%s)" x | _ -> "()")
  | "shiftl" | "shift_bits_left" | "sail_shiftleft" ->
      (match a with [ x; y ] -> Printf.sprintf "(%s).wrapping_shl((%s) as u32)" x y | _ -> "()")
  | "shiftr" | "shift_bits_right" | "sail_shiftright" ->
      (match a with [ x; y ] -> Printf.sprintf "(%s).wrapping_shr((%s) as u32)" x y | _ -> "()")
  | "shift_bits_right_arith" | "sail_arith_shiftright" ->
      (match a with
       | [ x; y ] ->
           let w = Option.bind (exp_typ whole) typ_width |> Option.value ~default:64 in
           Printf.sprintf "(((%s as %s).wrapping_shr((%s) as u32)) as %s)" x (signed_rust w) y (bits_rust w)
       | _ -> "()")
  | "eq_vec" | "eq_bits" | "equal" | "eq_anything" | "eq_bool" -> bin "=="
  | "neq_vec" | "neq_bits" -> bin "!="
  | "lt_signed" | "<_s" ->
      (match (a, args) with
       | [ x; y ], arg :: _ ->
           let w = Option.bind (exp_typ arg) typ_width |> Option.value ~default:64 in
           Printf.sprintf "((%s as %s) < (%s as %s))" x (signed_rust w) y (signed_rust w)
       | _ -> "()")
  | "le_signed" | "<=_s" ->
      (match (a, args) with
       | [ x; y ], arg :: _ ->
           let w = Option.bind (exp_typ arg) typ_width |> Option.value ~default:64 in
           Printf.sprintf "((%s as %s) <= (%s as %s))" x (signed_rust w) y (signed_rust w)
       | _ -> "()")
  | "gt_signed" | ">_s" ->
      (match (a, args) with
       | [ x; y ], arg :: _ ->
           let w = Option.bind (exp_typ arg) typ_width |> Option.value ~default:64 in
           Printf.sprintf "((%s as %s) > (%s as %s))" x (signed_rust w) y (signed_rust w)
       | _ -> "()")
  | "ge_signed" | ">=_s" ->
      (match (a, args) with
       | [ x; y ], arg :: _ ->
           let w = Option.bind (exp_typ arg) typ_width |> Option.value ~default:64 in
           Printf.sprintf "((%s as %s) >= (%s as %s))" x (signed_rust w) y (signed_rust w)
       | _ -> "()")
  | "lt_unsigned" | "<_u" -> bin "<"
  | "le_unsigned" | "<=_u" -> bin "<="
  | "gt_unsigned" | ">_u" -> bin ">"
  | "ge_unsigned" | ">=_u" -> bin ">="
  | "add_int" | "add_atom" -> meth "wrapping_add"
  | "mult_int" | "mult_atom" -> meth "wrapping_mul"
  | "negate" | "negate_atom" -> (match a with [ x ] -> Printf.sprintf "(((%s) as i128).wrapping_neg())" x | _ -> "()")
  | "pow2" -> (match a with [ x ] -> Printf.sprintf "(1i128.wrapping_shl((%s) as u32))" x | _ -> "()")
  | "quot_round_zero" | "tdiv_int" | "quot_positive_round_zero" -> (match a with [ x; y ] -> Printf.sprintf "((%s).wrapping_div(%s))" x y | _ -> "()")
  | "rem_round_zero" | "tmod_int" | "rem_positive_round_zero" -> (match a with [ x; y ] -> Printf.sprintf "((%s).wrapping_rem(%s))" x y | _ -> "()")
  | "to_bits_truncate" ->
      (match List.rev a with
       | x :: _ ->
           let wo = Option.bind (exp_typ whole) typ_width |> Option.value ~default:64 in
           Printf.sprintf "((%s) as %s)" x (bits_rust wo)
       | _ -> "()")
  | "bitvector_update" ->
      (match a with
       | [ v; i; bit ] -> Printf.sprintf "(((%s) & !(1u64.wrapping_shl((%s) as u32))) | (((%s) as u64).wrapping_shl((%s) as u32)))" v i bit i
       | _ -> "()")
  | "sub_int" | "sub_atom" -> meth "wrapping_sub"
  | "mul_int" -> meth "wrapping_mul"
  | "lt_int" | "lt_atom" -> bin "<"
  | "le_int" | "lteq_int" -> bin "<="
  | "gt_int" | "gt_atom" -> bin ">"
  | "ge_int" | "gteq_int" -> bin ">="
  | "eq_int" -> bin "=="
  | "and_bool" -> bin "&&"
  | "or_bool" -> bin "||"
  | "not_bool" | "not" -> (match a with [ x ] -> Printf.sprintf "(!%s)" x | _ -> "()")
  | "bool_to_bit" | "bool_bit_forwards" -> (match a with [ x ] -> Printf.sprintf "(if %s { 1 } else { 0 })" x | _ -> "()")
  | "bit_to_bool" | "bool_bit_backwards" -> (match a with [ x ] -> Printf.sprintf "(%s != 0)" x | _ -> "()")
  | "zeros" | "sail_zeros" -> "0"
  | "ones" | "sail_ones" -> (match Option.bind (exp_typ whole) typ_width with Some w -> Printf.sprintf "(%s as %s)" (mask w) (bits_rust w) | None -> "0xffffffffffffffffu64")
  | "sign_extend" | "sail_sign_extend" ->
      (match (List.rev a, List.rev args) with
       | x :: _, arg :: _ ->
           let wi = Option.bind (exp_typ arg) typ_width |> Option.value ~default:64 in
           let wo = Option.bind (exp_typ whole) typ_width |> Option.value ~default:64 in
           (* Shift within the Rust storage width, not the Sail
              width: sign_extend to bits(63) stored in u64 must put
              the sign bit at 63, then mask back to 63 bits. *)
           let rw = if wo <= 8 then 8 else if wo <= 16 then 16
                    else if wo <= 32 then 32 else if wo <= 64 then 64
                    else 128 in
           if wi >= wo then x
           else if wo >= rw then
             Printf.sprintf "(((((%s as %s).wrapping_shl(%d)) as %s).wrapping_shr(%d)) as %s)" x (bits_rust wo) (rw - wi) (signed_rust wo) (rw - wi) (bits_rust wo)
           else
             Printf.sprintf "((((((%s as %s).wrapping_shl(%d)) as %s).wrapping_shr(%d)) as %s) & (%s as %s))" x (bits_rust wo) (rw - wi) (signed_rust wo) (rw - wi) (bits_rust wo) (mask wo) (bits_rust wo)
       | _ -> "()")
  | "zero_extend" | "sail_zero_extend" ->
      (match List.rev a with
       | x :: _ ->
           let wo = Option.bind (exp_typ whole) typ_width |> Option.value ~default:64 in
           Printf.sprintf "(%s as %s)" x (bits_rust wo)
       | _ -> "()")
  | "vector_access" | "access_vec" | "bitvector_access" | "plain_vector_access" ->
      (match (a, args) with
       | [ _v; i ], [ E_aux (E_id rid, _); _ ]
         when string_of_id rid = "pmpcfg_n" ->
           Printf.sprintf "PmpcfgEnt { bits: __ctx.pmpcfg_n[%s as usize] }" i
       | [ v; i ], [ arg; _ ] ->
           let is_bits = match exp_typ arg with
             | Some (Typ_aux (Typ_app (id, _), _)) -> string_of_id id = "bits" || string_of_id id = "bitvector"
             | _ -> false in
           if is_bits then Printf.sprintf "(((%s).wrapping_shr((%s) as u32)) & 1)" v i
           else Printf.sprintf "%s[%s as usize]" v i
       | _ -> "()")
  | "vector_subrange" | "subrange_bits" | "subrange" ->
      (match a with
       | [ x; hi; lo ] ->
           let w = Option.bind (exp_typ whole) typ_width |> Option.value ~default:64 in
           Printf.sprintf "(((((%s) as u128).wrapping_shr((%s) as u32)) & (if (((%s).wrapping_sub(%s)).wrapping_add(1i128)) >= 128i128 { 0xffffffffffffffffffffffffffffffffu128 } else { (1u128.wrapping_shl((((%s).wrapping_sub(%s)).wrapping_add(1i128)) as u32)).wrapping_sub(1) })) as %s)" x lo hi lo hi lo (bits_rust w)
       | _ -> "()")
  | "append_bits" | "concat" | "bitvector_concat" ->
      (match (a, args) with
       | [ x; y ], [ _; arg2 ] ->
           let w2 = Option.bind (exp_typ arg2) typ_width |> Option.value ~default:0 in
           let wo = Option.bind (exp_typ whole) typ_width |> Option.value ~default:64 in
           Printf.sprintf "(((((%s) as u128).wrapping_shl(%d)) | ((%s) as u128)) as %s)" x w2 y (bits_rust wo)
       | _ -> "()")
  | "unsigned" -> (match List.rev a with x :: _ -> Printf.sprintf "(%s as i128)" x | _ -> "()")
  | "signed" ->
      (match (List.rev a, List.rev args) with
       | x :: _, arg :: _ ->
           let wi = Option.bind (exp_typ arg) typ_width |> Option.value ~default:64 in
           if wi >= 128 then Printf.sprintf "((%s) as i128)" x
           else Printf.sprintf "((((%s as u128).wrapping_shl(%d)) as i128).wrapping_shr(%d))" x (128 - wi) (128 - wi)
       | _ -> "()")
  | "rotate_bits_left" | "rotatel" ->
      (match a with [ x; y ] -> Printf.sprintf "(%s).rotate_left((%s) as u32)" x y | _ -> "()")
  | "rotate_bits_right" | "rotater" ->
      (match a with [ x; y ] -> Printf.sprintf "(%s).rotate_right((%s) as u32)" x y | _ -> "()")
  | "count_ones" -> (match a with [ x ] -> Printf.sprintf "((%s).count_ones() as i128)" x | _ -> "()")
  | "count_leading_zeros" -> (match a with [ x ] -> Printf.sprintf "((%s).leading_zeros() as i128)" x | _ -> "()")
  | "count_trailing_zeros" -> (match a with [ x ] -> Printf.sprintf "((%s).trailing_zeros() as i128)" x | _ -> "()")
  | "rev8" -> (match a with [ x ] -> Printf.sprintf "(%s).swap_bytes()" x | _ -> "()")
  | "brev8" -> (match a with [ x ] -> Printf.sprintf "brev8(%s)" x | _ -> "()")
  | "reverse_bits" -> (match a with [ x ] -> Printf.sprintf "reverse_bits64(%s as u64)" x | _ -> "()")
  | "carryless_mul" -> (match a with [ x; y ] -> Printf.sprintf "carryless_mul(%s, %s)" x y | _ -> "()")
  | "carryless_mulr" -> (match a with [ x; y ] -> Printf.sprintf "carryless_mulr(%s, %s)" x y | _ -> "()")
  | "to_bits" | "get_slice_int" ->
      (match List.rev a with
       | x :: _ -> let wo = Option.bind (exp_typ whole) typ_width |> Option.value ~default:64 in
                   Printf.sprintf "((%s) as %s)" x (bits_rust wo)
       | _ -> "()")
  | "internal_error" ->
      (* Thread a literal message into the panic (P4-lite vector
         stubs name their category); non-literal messages (string
         concatenation) keep the generic text. Escape for Rust. *)
      let msg = match args with
        | [ _; _; E_aux (E_lit (L_aux (L_string m, _)), _) ] -> m
        | _ -> "sail internal_error" in
      let esc = String.concat "" (List.map (function
        | '"' -> "\\\"" | '\\' -> "\\\\"
        | '\n' -> "\\n" | '\r' -> "\\r" | '\t' -> "\\t"
        | c when Char.code c < 32 || Char.code c = 127 -> " "
        | c -> String.make 1 c) (List.of_seq (String.to_seq msg))) in
      Printf.sprintf "panic!(\"%s\")" esc
  | "reserved_behavior" -> "panic!(\"sail reserved_behavior\")"
  | "dec_str" | "bits_str" | "hex_bits_str" | "hex_bits_backwards"
  | "concat_str" -> "0"
  | "hex_bits_backwards_matches" -> "false"
  | "print_log" | "print_endline" -> "()"
  | "neq_int" -> bin "!="
  | "min_int" -> (match a with [ x; y ] -> Printf.sprintf "(if %s < %s { %s } else { %s })" x y x y | _ -> "()")
  | "max_int" -> (match a with [ x; y ] -> Printf.sprintf "(if %s > %s { %s } else { %s })" x y x y | _ -> "()")
  | "==>" -> (match a with [ x; y ] -> Printf.sprintf "((!%s) || %s)" x y | _ -> "()")
  | "sail_mask" | "trunc" | "to_bits_checked" ->
      (match List.rev a with
       | x :: _ ->
           let wo = Option.bind (exp_typ whole) typ_width |> Option.value ~default:64 in
           Printf.sprintf "((%s) as %s)" x (bits_rust wo)
       | _ -> "()")
  | "lowest_index_of" ->
      (match (a, args) with
       | [ x; b ], arg :: _ ->
           let w = Option.bind (exp_typ arg) typ_width |> Option.value ~default:64 in
           Printf.sprintf "lowest_index_of64((%s) as u128, (%s) as u128, %d)" x b w
       | _ -> "None")
  | "least_significant_zero" ->
      (match (a, args) with
       | [ x ], arg :: _ ->
           let w = Option.bind (exp_typ arg) typ_width |> Option.value ~default:64 in
           Printf.sprintf "lowest_index_of64((%s) as u128, 0, %d)" x w
       | _ -> "None")
  | "least_significant_one" ->
      (match (a, args) with
       | [ x ], arg :: _ ->
           let w = Option.bind (exp_typ arg) typ_width |> Option.value ~default:64 in
           Printf.sprintf "lowest_index_of64((%s) as u128, 1, %d)" x w
       | _ -> "None")
  | "highest_index_of" ->
      (match (a, args) with
       | [ x; b ], arg :: _ ->
           let w = Option.bind (exp_typ arg) typ_width |> Option.value ~default:64 in
           Printf.sprintf "highest_index_of64((%s) as u128, (%s) as u128, %d)" x b w
       | _ -> "None")
  | "most_significant_zero" ->
      (match (a, args) with
       | [ x ], arg :: _ ->
           let w = Option.bind (exp_typ arg) typ_width |> Option.value ~default:64 in
           Printf.sprintf "highest_index_of64((%s) as u128, 0, %d)" x w
       | _ -> "None")
  | "most_significant_one" ->
      (match (a, args) with
       | [ x ], arg :: _ ->
           let w = Option.bind (exp_typ arg) typ_width |> Option.value ~default:64 in
           Printf.sprintf "highest_index_of64((%s) as u128, 1, %d)" x w
       | _ -> "None")
  | "idx_is_member" -> "true" (* config tselects are 0..7 for every type *)
  | "info_at_index" -> "32888u16" (* disabled|icount|itrigger|etrigger|mcontrol6 *)
  | "collect_info" -> (match a with [ _; _; info ] -> info | _ -> "0")
  | "tselects_of_config" -> "0"
  | "find_trigger_config_at" ->
      (match a with
       | tt :: _ ->
           let modes = "TriggerPrivilegeModes { m: true, s: true, u: true, vs: true, vu: true }" in
           let textra = "Some(TextraConfig { mhselect: MhselectConfig { mcontext_match: true, vmid_match: true }, sselect: SselectConfig { scontext_match: true, asid_match: true } })" in
           Printf.sprintf
             "(match %s { TrigType::TT_mcontrol6 => Some(TriggerConfig::mcontrol6 { value: Mcontrol6Config { maskmax6: 63i128, address_select_matches_all_addresses: true, supported_address_access_sizes: SupportedAddressAccessSizes { bits8: true, bits16: true, bits32: true, bits48: true, bits64: true, bits128: true }, supported_data_access_sizes: SupportedDataAccessSizes { bits8: true, bits16: true, bits32: true, bits48: true, bits64: true }, allowed_modes: %s, allowed_accesses: AllowedAccesses::Allow_All, allow_chain: true, textra_cfg: %s, tselects: 0 } }), TrigType::TT_icount => Some(TriggerConfig::icount { value: IcountConfig { count_is_hardwired_one: false, self_write_sets_pending: true, allowed_modes: %s, textra_cfg: %s, tselects: 0 } }), TrigType::TT_itrigger => Some(TriggerConfig::itrigger { value: ItriggerConfig { supported_interrupts: 0x3eee, allowed_modes: %s, textra_cfg: %s, tselects: 0 } }), TrigType::TT_etrigger => Some(TriggerConfig::etrigger { value: EtriggerConfig { supported_exceptions: 0xfdbfff, allowed_modes: %s, textra_cfg: %s, tselects: 0 } }), _ => None })"
             tt modes textra modes textra modes textra modes textra
       | _ -> "None")
  | "undefined_Privilege" -> "Privilege::Machine"
  | "getbyte" -> (match a with [ x; i ] -> Printf.sprintf "getbyte(%s, %s)" x i | _ -> "()")
  | "update_subrange_bits" | "vector_update_subrange" ->
      (match a with
       | [ v; hi; lo; x ] ->
           let wo = Option.bind (exp_typ whole) typ_width |> Option.value ~default:64 in
           Printf.sprintf "(update_subrange_bits((%s) as u64, %s, %s, (%s) as u64) as %s)"
             v hi lo x (bits_rust wo)
       | _ -> "()")
  | _ when String.ends_with ~suffix:"_callback" name -> "()"
  | "csr_name_map" -> "0"
  | "sail_barrier" -> "()"
  | "get_16_random_bits" -> "__ctx.seed_entropy"
  | "external_interrupts_pending" ->
      (* SIG external set only: MEI/SEI/SGEI/VSEI.  MSIP/SSIP in
         platform_pending are software inputs, not external;
         read_mip adds SSI separately and MSIP only via
         update_mip, so they must not leak into the mip dest. *)
      "Minterrupts { bits: __ctx.platform_pending & 0x1e00 }"
  | "supervisor_software_interrupt_pending" ->
      "((__ctx.platform_pending.wrapping_shr(1)) & 1) != 0"
  | "machine_software_interrupt_pending" ->
      "((__ctx.platform_pending.wrapping_shr(3)) & 1) != 0"
  | "guest_external_interrupts_pending" -> "__ctx.guest_external"
  | "neq_anything" -> bin "!="
  | "__id" -> (match a with [ x ] -> x | _ -> "()")
  | "get_sew" -> "enables.sew"
  | "in32BitMode" -> "(enables.xlen == 32)"
  | "virtual_memory_supported" -> "enables.vm"
  | "zicfiss_xSSE" -> "enables.cur.zicfiss"
  | "validDoubleRegs" -> "(!(enables.cur.zdinx && enables.xlen == 32))"
  | "currentlyEnabled" | "hartSupports" ->
      (match args with
       | [ E_aux (E_id id, _) ] ->
           let ext = string_of_id id in
           let field = String.lowercase_ascii
             (if String.starts_with ~prefix:"Ext_" ext
              then String.sub ext 4 (String.length ext - 4) else ext) in
           let known = [ "m"; "a"; "f"; "d"; "c"; "b"; "v"; "s"; "u"; "h"; "zca"; "zcb"; "zcd"; "zcf"; "zcmop"; "zcmp"; "zcmt"; "zba"; "zbb"; "zbc"; "zbs"; "zbkb"; "zbkc"; "zbkx"; "zkne"; "zknd"; "zknh"; "zksed"; "zksh"; "zicond"; "zicsr"; "zifencei"; "zimop"; "zfa"; "zfh"; "zfhmin"; "zfbfmin"; "zfinx"; "zdinx"; "zhinx"; "zhinxmin"; "zicbom"; "zicbop"; "zicboz"; "zicfilp"; "zicfiss"; "zmmul"; "zaamo"; "zabha"; "zacas"; "zalrsc"; "za64rs"; "za128rs"; "zama16b"; "ziccamoa"; "ziccamoc"; "ziccrse"; "ziccif"; "zicclsm"; "zic64b"; "zkt"; "zkr"; "sdtrig"; "smstateen"; "ssstateen"; "smcsrind"; "sscsrind"; "sha"; "shcounterenw"; "shgatpa"; "shlcofideleg"; "shtvala"; "shvsatpa"; "shvstvala"; "shvstvecd"; "smcdeleg"; "smcntrpmf"; "smdbltrp"; "smrnmi"; "smmpm"; "smnpm"; "ss1p12"; "ss1p13"; "ssccfg"; "ssccptr"; "sscofpmf"; "sscounterenw"; "ssdbltrp"; "ssnpm"; "sspm"; "ssqosid"; "ssstrict"; "sstc"; "sstvala"; "sstvecd"; "ssu64xl"; "supm"; "sv32"; "sv39"; "sv48"; "sv57"; "svade"; "svadu"; "svbare"; "svinval"; "svnapot"; "svpbmt"; "svrsw60t59b"; "svukte"; "svvptc"; "zawrs"; "zibi"; "zicntr"; "zihintntl"; "zihintpause"; "zihpm"; "zilx"; "zve32f"; "zve32x"; "zve64d"; "zve64f"; "zve64x"; "zvfh"; "zvfhmin"; "zvbb"; "zvbc"; "zvkb"; "zvkg"; "zvkn"; "zvknc"; "zvkned"; "zvkng"; "zvknha"; "zvknhb"; "zvks"; "zvksc"; "zvksed"; "zvksg"; "zvksh"; "zvkt"; "zvabd"; "zvfbfmin"; "zvfbfwma"; "zvl32b"; "zvl64b"; "zvl128b"; "zvl256b"; "zvl512b"; "zvl1024b"; "zvl2048b"; "zvl4096b"; "zvl8192b"; "zvl16384b"; "zvl32768b"; "zvl65536b" ] in
           if List.mem field known then
             "enables." ^ (if name = "hartSupports" then "hs." else "cur.") ^ field
           else begin
             err loc ("unknown extension in Enables cut: " ^ ext
                      ^ " (add a field to ExtSet; no silent default)");
             "enables.cur.m"
           end
       | _ -> err loc (name ^ " cut needs a literal extension"); "enables.cur.m")
  | _ when String.starts_with ~prefix:"riscv_" name ->
      (match List.find_opt (fun (n, _, _, _) -> n = name) softfloat_runtime with
       | Some ("riscv_f32ToBF16", _, _, _) ->
           err loc "SoftFloat val riscv_f32ToBF16 not admitted (Zfbfmin config-off)";
           "panic!(\"unadmitted SoftFloat val\")"
       | Some (_, sn, arity, _) ->
           if List.length a <> arity then
             err loc (name ^ " arity: runtime contract takes "
                      ^ string_of_int arity ^ " arguments");
           "crate::isa::pure::" ^ sn ^ "(" ^ String.concat ", " a ^ ")"
       | None ->
           err loc ("unknown SoftFloat val (not in softfloat_interface.sail): " ^ name);
           "panic!(\"unknown SoftFloat val\")")
  | _ ->
      (match Hashtbl.find_opt outcome_ctor name with
       | Some k ->
           (match a with [ x ] -> k ^ "(" ^ x ^ ")" | _ -> k)
       | None ->
      (match Hashtbl.find_opt ctor_type name with
       | Some t ->
           let a = match args with
             | [ E_aux (E_tuple es, _) ] -> List.map exp_rust es
             | _ -> a in
           let a =
             (* Ok/Some/Err payload width coercion (xlen clauses). *)
             let payload_w =
               match (name, exp_typ whole) with
               | ("Ok", Some (Typ_aux (Typ_app (id, [ A_aux (A_typ t, _); _ ]), _)))
                 when string_of_id id = "result" -> typ_width t
               | ("Err", Some (Typ_aux (Typ_app (id, [ _; A_aux (A_typ t, _) ]), _)))
                 when string_of_id id = "result" -> typ_width t
               | ("Some", Some (Typ_aux (Typ_app (id, [ A_aux (A_typ t, _) ]), _)))
                 when string_of_id id = "option" -> typ_width t
               | _ -> None in
             match (payload_w, a) with
             | Some w, [ x ] -> [ Printf.sprintf "((%s) as %s)" x (bits_rust w) ]
             | _ -> a in
           let qual = if t = "option" || t = "result" then rust_ident name
                      else rust_type_ident t ^ "::" ^ rust_ident name in
           (match args with
            | [] when qual = "Some" || qual = "Ok" || qual = "Err" ->
                qual ^ "(())"
            | [] -> qual
            | [ E_aux (E_lit (L_aux (L_unit, _)), _) ]
              when qual = "Some" || qual = "Ok" || qual = "Err" ->
                qual ^ "(())"
            | [ E_aux (E_lit (L_aux (L_unit, _)), _) ] -> qual
            | [ E_aux (E_tuple _, _) ]
              when qual = "Some" || qual = "Ok" || qual = "Err" ->
                qual ^ "((" ^ String.concat ", " a ^ "))"
            | _ when qual = "Some" || qual = "Ok" || qual = "Err" ->
                qual ^ "(" ^ String.concat ", " a ^ ")"
            | _ -> qual ^ " { " ^ String.concat ", "
                     (List.map2 (fun f x -> f ^ ": " ^ x)
                        (variant_fields (List.length a)) a) ^ " }")
       | None ->
           bump ("app:" ^ name);
           let a = match args with
             | [ E_aux (E_lit (L_aux (L_unit, _)), _) ] -> []
             | _ -> a in
           (* Cast arguments to declared parameter widths: Sail
              width coercions (xlen-guarded clauses, symbolic
              subranges) otherwise leak u32/u128 into u64 slots. *)
           let a =
             match Hashtbl.find_opt valspec_ty name with
             | Some (_, Typ_aux (Typ_fn (ats, _), _)) ->
                 List.mapi (fun i x ->
                   match List.nth_opt ats i with
                   | Some t ->
                       (match typ_width t with
                        | Some w -> Printf.sprintf "((%s) as %s)" x (bits_rust w)
                        | None ->
                            (match t with
                             | Typ_aux (Typ_id id, _)
                               when List.mem (string_of_id id)
                                      [ "int"; "nat"; "atom" ] ->
                                 Printf.sprintf "((%s) as i128)" x
                             | Typ_aux (Typ_app (id, _), _)
                               when List.mem (string_of_id id)
                                      [ "range"; "int"; "atom" ] ->
                                 Printf.sprintf "((%s) as i128)" x
                             | _ -> x))
                   | None -> x) a
             | _ -> a in
           let a =
             if Hashtbl.mem ctx_param_fns name && !cur_has_ctx then
               List.map2 (fun arg x -> match arg with
                 | E_aux (E_id id, _) when string_of_id id = "ctx" ->
                     "__ctx"
                 | _ -> x) args a
             else a in
           let extra =
             (if Hashtbl.mem needs_enables name
                 && not (Hashtbl.mem ctx_param_fns name)
              then [ "enables" ] else [])
             @ (if Hashtbl.mem needs_state name
                   && not (Hashtbl.mem ctx_param_fns name)
                then [ "__ctx" ] else []) in
           (* A misa write changes currentlyEnabled for the CSR
              updates that follow it in the same instruction; the
              snapshot enables are pre-write, so re-derive them
              from the threaded post-write state. *)
           let extra =
             if name = "update_csrs_for_misa" then
               [ "rederive_enables(enables, __ctx)"; "__ctx" ]
             else extra in
           let call = rust_ident name ^ "("
                      ^ String.concat ", " (a @ extra) ^ ")" in
           if Hashtbl.mem needs_state name then begin
             if not !cur_has_ctx then
               err loc ("stateful call without SysState snapshot: " ^ name);
             Printf.sprintf "{ let (__r, __c) = %s; __ctx = __c; __r }" call
           end else call))

let attr_string annot =
  List.map (fun (_, name, data) ->
    name ^ (match data with None -> "" | Some d -> " " ^ Ast_util.string_of_attribute_data d)) (Ast_util.get_def_attributes annot)
  |> String.concat "; "

let rust_typ_of t = match t with Typ_aux (_, l) -> rust_typ l t

let collect_ctors defs =
  List.iter (fun (DEF_aux (aux, _)) ->
    match aux with
    | DEF_type (TD_aux (TD_variant (id, _, unions, _), _)) ->
        Hashtbl.replace type_names (string_of_id id) ();
        ignore (rust_type_ident (string_of_id id));
        List.iter (fun (Tu_aux (Tu_ty_id (_, cid), _)) -> Hashtbl.replace ctor_type (string_of_id cid) (string_of_id id)) unions;
        (match unions with
         | [ Tu_aux (Tu_ty_id (t1, c1), _); Tu_aux (Tu_ty_id (t2, c2), _) ]
           when string_of_id id <> "result"
             && String.starts_with ~prefix:"Ok" (string_of_id c1)
             && String.starts_with ~prefix:"Err" (string_of_id c2) ->
             Hashtbl.replace outcome_ctor (string_of_id c1) "Ok";
             Hashtbl.replace outcome_ctor (string_of_id c2) "Err";
             ignore t2;
             Hashtbl.replace outcome_type (string_of_id id)
               (match t1 with
                | Typ_aux (Typ_id tid, _) -> rust_type_ident (string_of_id tid)
                | Typ_aux (Typ_tuple ts, _) -> "(" ^ String.concat ", " (List.map rust_typ_of ts) ^ ")"
                | t -> rust_typ_of t)
         | _ -> ())
    | DEF_type (TD_aux (TD_enum (id, ctors, _), _)) ->
        Hashtbl.replace type_names (string_of_id id) ();
        ignore (rust_type_ident (string_of_id id));
        List.iter (fun (cid, _) -> Hashtbl.replace ctor_type (string_of_id cid) (string_of_id id)) ctors
    | DEF_type (TD_aux (TD_record (id, _, _, _), _)) ->
        Hashtbl.replace type_names (string_of_id id) ();
        ignore (rust_type_ident (string_of_id id))
    | DEF_type (TD_aux (TD_bitfield (id, _, _), _)) ->
        Hashtbl.replace type_names (string_of_id id) ();
        ignore (rust_type_ident (string_of_id id))
    | DEF_type (TD_aux (TD_abbrev (id, _, _), _)) ->
        ignore (rust_type_ident (string_of_id id))
    | DEF_scattered (SD_aux (SD_unioncl (uid, Tu_aux (Tu_ty_id (t, cid), _)), _)) ->
        Hashtbl.replace ctor_type (string_of_id cid) (string_of_id uid);
        scattered_ctors := (string_of_id uid,
          (string_of_id cid,
           match t with
           | Typ_aux (Typ_id tid, _) when string_of_id tid = "unit" -> ""
           | Typ_aux (Typ_tuple ts, _) ->
               " { " ^ String.concat ", "
                 (List.mapi (fun i t -> "f" ^ string_of_int i ^ ": " ^ rust_typ_of t) ts) ^ " }"
           | t -> " { value: " ^ rust_typ_of t ^ " }")) :: !scattered_ctors
    | DEF_scattered (SD_aux (SD_enumcl (tid, cid), _)) ->
        Hashtbl.replace ctor_type (string_of_id cid) (string_of_id tid);
        scattered_ctors := (string_of_id tid, (string_of_id cid, "")) :: !scattered_ctors
    | DEF_register (DEC_aux (DEC_reg (_, id, _), _)) ->
        Hashtbl.replace register_names (string_of_id id) ()
    | DEF_scattered (SD_aux (SD_function (id, tannot), _)) ->
        (match tannot with
         | Typ_annot_opt_aux (Typ_annot_opt_some (_, t), _) ->
             Hashtbl.replace scattered_sig (string_of_id id) t
         | _ -> ())
    | DEF_fundef (FD_aux (FD_function (_, _, funcls), _)) ->
        (match funcls with
         | FCL_aux (FCL_funcl (fid, Pat_aux (Pat_exp (pat, _), _)), _) :: _ ->
             let params = match pat with
               | P_aux (P_tuple ps, _) -> ps | p -> [ p ] in
             if List.exists (fun p -> match p with
                  | P_aux (P_id id, _) -> string_of_id id = "ctx"
                  | P_aux (P_typ (_, P_aux (P_id id, _)), _) ->
                      string_of_id id = "ctx"
                  | _ -> false) params
             then Hashtbl.replace ctx_param_fns (string_of_id fid) ()
         | _ -> ());
        if List.length funcls > 1 then
        List.iter (fun (FCL_aux (FCL_funcl (id, pexp), _)) ->
          let name = string_of_id id in
          let clause = match pexp with
            | Pat_aux (Pat_exp (pat, body), _) -> (pat, None, body)
            | Pat_aux (Pat_when (pat, guard, body), _) ->
                (pat, Some guard, body) in
          let prev = Option.value (Hashtbl.find_opt scattered_clauses name)
                       ~default:[] in
          Hashtbl.replace scattered_clauses name (prev @ [ clause ])) funcls
    | DEF_scattered (SD_aux (SD_funcl (FCL_aux (FCL_funcl (id, pexp), _)), _)) ->
        let name = string_of_id id in
        if not (List.mem name [ "currentlyEnabled"; "hartSupports" ]) then begin
          let clause = match pexp with
            | Pat_aux (Pat_exp (pat, body), _) -> (pat, None, body)
            | Pat_aux (Pat_when (pat, guard, body), _) ->
                (pat, Some guard, body) in
          let prev = Option.value (Hashtbl.find_opt scattered_clauses name)
                       ~default:[] in
          Hashtbl.replace scattered_clauses name (prev @ [ clause ])
        end
    | _ -> ()) defs

(* Scattered-clause pattern compiler: (pre-bindings, conditions,
   post-bindings) against a scrutinee expression. Concat patterns
   (e.g. 0b0011001 @ index in CSR clauses) reuse concat_pat. *)
let rec clause_pat loc scrut pat =
  let merge xs =
    (List.concat_map (fun (a, _, _) -> a) xs,
     List.concat_map (fun (_, c, _) -> c) xs,
     List.concat_map (fun (_, _, b) -> b) xs) in
  match pat with
  | P_aux (P_wild, _) -> ([], [], [])
  | P_aux (P_id id, _) ->
      let n = string_of_id id in
      (match Hashtbl.find_opt ctor_type n with
       | Some _ -> ([], [ Printf.sprintf "(%s == %s)" scrut (pat_rust pat) ], [])
       | None -> ([ Printf.sprintf "let %s = %s;" (rust_ident n) scrut ], [], []))
  | P_aux (P_lit lit, (lloc, _)) ->
      ([], [ Printf.sprintf "(%s == %s)" scrut (lit_rust lloc lit) ], [])
  | P_aux (P_tuple ps, _) ->
      merge (List.mapi (fun i sub ->
        clause_pat loc (Printf.sprintf "%s.%d" scrut i) sub) ps)
  | P_aux (P_vector_concat segs, _) ->
      let w = Option.value (pat_width pat) ~default:32 in
      concat_pat scrut w segs
  | P_aux (P_typ (_, inner), _) -> clause_pat loc scrut inner
  | P_aux (P_as (inner, id), _) ->
      let (a, c, b) = clause_pat loc scrut inner in
      (Printf.sprintf "let %s = %s;" (rust_ident (string_of_id id)) scrut :: a, c, b)
  | P_aux (P_struct (_, fields, _), _) ->
      merge (List.map (fun (fid, sub) ->
        clause_pat loc (Printf.sprintf "(%s).%s" scrut (rust_ident (string_of_id fid))) sub)
        fields)
  | P_aux (P_vector ps, _) ->
      merge (List.mapi (fun i sub ->
        clause_pat loc (Printf.sprintf "%s[%d]" scrut i) sub) ps)
  | P_aux (P_app (id, ps), _) ->
      let c = string_of_id id in
      let qual = match Hashtbl.find_opt outcome_ctor c with
        | Some k -> k
        | None -> (match Hashtbl.find_opt ctor_type c with
                   | Some ("option" | "result") -> rust_ident c
                   | Some t -> rust_type_ident t ^ "::" ^ rust_ident c
                   | None -> rust_ident c) in
      let ps = match ps with
        | [ P_aux (P_tuple ps', _) ] -> ps'
        | _ -> ps in
      (match ps with
       | [] | [ P_aux (P_lit (L_aux (L_unit, _)), _) ] ->
           if qual = "Some" || qual = "Ok" || qual = "Err" then
             ([], [ Printf.sprintf "(match %s { %s(_) => true, _ => false })"
                      scrut qual ], [])
           else
             ([], [ Printf.sprintf "(%s == %s)" scrut qual ], [])
       | _ ->
           let fields = variant_fields (List.length ps) in
           let pat_str =
             if qual = "Some" || qual = "Ok" || qual = "Err"
             then qual ^ "(_)"
             else qual ^ " { .. }" in
           let cond = Printf.sprintf
             "(match %s { %s => true, _ => false })" scrut pat_str in
           let subs = List.map2 (fun f sub ->
             let extract =
               if qual = "Some" || qual = "Ok" || qual = "Err"
               then Printf.sprintf
                      "(match %s { %s(__v) => __v, _ => panic!(\"clause extract\") })"
                      scrut qual
               else Printf.sprintf
                      "(match %s { %s { %s: __v, .. } => __v, _ => panic!(\"clause extract\") })"
                      scrut qual f in
             clause_pat loc extract sub) fields ps in
           let (a, c2, b) = merge subs in
           (a, cond :: c2, b))
  | P_aux (_, (ploc, _)) ->
      err ploc "unsupported scattered clause pattern"; ([], [ "false" ], [])

(* Cast a body to the declared return width (bits / Result<bits> /
   Option<bits>): xlen-guarded clauses return bits(32) where the
   signature says xlenbits, pinned to u64 here. *)
let ret_cast ret_ty body =
  let bits_cast t x =
    match typ_width t with
    | Some w -> Printf.sprintf "((%s) as %s)" x (bits_rust w)
    | None -> x in
  match ret_ty with
  | Typ_aux (Typ_app (id, [ A_aux (A_typ t, _); A_aux (A_typ et, _) ]), _)
    when string_of_id id = "result" ->
      Printf.sprintf
        "({ let __m: Result<%s, %s> = { %s }; match __m { Ok(__v) => Ok(%s), Err(__e) => Err(__e) } })"
        (rust_typ_of t) (rust_typ_of et) body (bits_cast t "__v")
  | Typ_aux (Typ_app (id, [ A_aux (A_typ t, _) ]), _)
    when string_of_id id = "option" ->
      Printf.sprintf
        "({ let __m: Option<%s> = { %s }; match __m { Some(__v) => Some(%s), None => None } })"
        (rust_typ_of t) body (bits_cast t "__v")
  | t -> bits_cast t (Printf.sprintf "{ %s }" body)

let emit_scattered buf loc name =
  match Hashtbl.find_opt scattered_clauses name with
  | None -> ()
  | Some clauses ->
      bump "scattered-dispatch";
      let arg_tys, ret_ty =
        match Hashtbl.find_opt valspec_ty name with
        | Some (_, Typ_aux (Typ_fn (ats, rt), _)) -> (ats, rt)
        | _ -> (match Hashtbl.find_opt scattered_sig name with
                | Some (Typ_aux (Typ_fn (ats, rt), _)) -> (ats, rt)
                | Some rt -> ([], rt)
                | None -> err loc ("scattered fn without signature: " ^ name);
                          ([], Typ_aux (Typ_id (mk_id "unit"), loc))) in
      let params = List.mapi (fun i t ->
        Printf.sprintf "__a%d: %s" i (rust_typ loc t)) arg_tys in
      let params = params
        @ (if Hashtbl.mem needs_enables name then [ "enables: Enables" ] else [])
        @ (if Hashtbl.mem needs_state name then [ "ctx: SysState" ] else []) in
      let scrut = match arg_tys with
        | [ _ ] -> "__a0"
        | _ -> "(" ^ String.concat ", "
                 (List.mapi (fun i _ -> "__a" ^ string_of_int i) arg_tys) ^ ")" in
      let prev_ctx = !cur_has_ctx and prev_ret = !cur_ret_tuple in
      cur_has_ctx := Hashtbl.mem needs_state name;
      cur_ret_tuple := Hashtbl.mem needs_state name;
      current_def := name;
      let arm (pat, guard, body) =
        let (pre, conds, post) = clause_pat loc scrut pat in
        let conds = match guard with
          | Some g -> conds @ [ "(" ^ exp_rust g ^ ")" ]
          | None -> conds in
        let cond = if conds = [] then "true"
                   else String.concat " && " conds in
        (String.concat " " pre, cond,
         String.concat " " post ^ " " ^ ret_cast ret_ty (exp_rust body)) in
      let arms = List.map arm clauses in
      (* Flat early-return dispatch: nested if/else chains make
         rustfmt (and rustc) pathological at 100+ clauses. *)
      let stateful = Hashtbl.mem needs_state name in
      let chain =
        String.concat "\n" (List.map (fun (pre, cond, body) ->
          if stateful then
            Printf.sprintf "{ %s if %s { let __ret = { %s }; return (__ret, __ctx); } }"
              pre cond body
          else
            Printf.sprintf "{ %s if %s { return { %s }; } }"
              pre cond body) arms)
        ^ Printf.sprintf "\n panic!(\"scattered clause fallthrough: %s\")" name in
      cur_has_ctx := prev_ctx; cur_ret_tuple := prev_ret;
      let ret = if Hashtbl.mem needs_state name
                then "(" ^ rust_typ loc ret_ty ^ ", SysState)"
                else rust_typ loc ret_ty in
      let body = if Hashtbl.mem needs_state name
                 then "{ let mut __ctx = ctx; let __ret = { " ^ chain
                      ^ " }; (__ret, __ctx) }"
                 else chain in
      Printf.bprintf buf "pub fn %s(%s) -> %s {\n    %s\n}\n\n"
        (rust_ident name) (String.concat ", " params) ret body

let def_rust buf (DEF_aux (aux, annot)) =
  let loc = annot.Coq_def_annot.loc in
  current_def := (match aux with
    | DEF_fundef (FD_aux (FD_function (_, _, FCL_aux (FCL_funcl (fid, _), _) :: _), _)) ->
        string_of_id fid
    | DEF_type (TD_aux (TD_variant (id, _, _, _), _)) -> "union " ^ string_of_id id
    | DEF_type (TD_aux (TD_record (id, _, _, _), _)) -> "struct " ^ string_of_id id
    | DEF_type (TD_aux (TD_enum (id, _, _), _)) -> "enum " ^ string_of_id id
    | DEF_type (TD_aux (TD_abbrev (id, _, _), _)) -> "abbrev " ^ string_of_id id
    | DEF_let (P_aux (P_id id, _), _) -> "let " ^ string_of_id id
    | DEF_let (P_aux (P_typ (_, P_aux (P_id id, _)), _), _) -> "let " ^ string_of_id id
    | _ -> "?");
  let attrs = attr_string annot in
  if attrs <> "" then Printf.bprintf buf "// sail-attrs: %s\n" attrs;
  match aux with
  | DEF_type (TD_aux (TD_record (id, _, fields, _), _)) ->
      bump "struct";
      Printf.bprintf buf "#[derive(Clone, Copy, PartialEq, Eq, Debug)]\npub struct %s {\n" (rust_type_ident (string_of_id id));
      List.iter (fun ((fid, t), _) -> Printf.bprintf buf "    pub %s: %s,\n" (rust_ident (string_of_id fid)) (rust_typ loc t)) fields;
      Printf.bprintf buf "}\n\n"
  | DEF_type (TD_aux (TD_variant (id, _, unions, _), _)) ->
      if List.mem (string_of_id id) [ "option"; "exception"; "result" ] then begin
        bump "union-builtin-skipped";
        Printf.bprintf buf "// %s is the Rust builtin / excluded throw type\n\n"
          (string_of_id id)
      end else if Hashtbl.mem outcome_type (string_of_id id) then begin
        bump "outcome-result";
        Printf.bprintf buf "// %s lowered to Result<_, Fault>\n\n" (string_of_id id)
      end else begin
      bump "union";
      Printf.bprintf buf "#[derive(Clone, Copy, PartialEq, Eq, Debug)]\npub enum %s {\n" (rust_type_ident (string_of_id id));
      List.iter (fun (Tu_aux (Tu_ty_id (t, cid), _)) ->
        match t with
        | Typ_aux (Typ_id tid, _) when string_of_id tid = "unit" ->
            Printf.bprintf buf "    %s,\n" (rust_ident (string_of_id cid))
        | Typ_aux (Typ_tuple ts, _) ->
            Printf.bprintf buf "    %s { %s },\n" (rust_ident (string_of_id cid))
              (String.concat ", " (List.mapi (fun i t -> "f" ^ string_of_int i ^ ": " ^ rust_typ loc t) ts))
        | _ -> Printf.bprintf buf "    %s { value: %s },\n" (rust_ident (string_of_id cid)) (rust_typ loc t)) unions;
      Printf.bprintf buf "}\n\n"
      end
  | DEF_type (TD_aux (TD_enum (id, ctors, _), _)) ->
      bump "enum";
      Printf.bprintf buf "#[derive(Clone, Copy, PartialEq, Eq, Debug)]\npub enum %s {\n" (rust_type_ident (string_of_id id));
      List.iter (fun (cid, _) -> Printf.bprintf buf "    %s,\n" (rust_ident (string_of_id cid))) ctors;
      Printf.bprintf buf "}\n\n"
  | DEF_type (TD_aux (TD_abbrev (id, [], A_aux (A_typ t, _)), _)) ->
      bump "abbrev";
      Printf.bprintf buf "pub type %s = %s;\n\n" (rust_type_ident (string_of_id id)) (rust_typ loc t)
  | DEF_type (TD_aux (TD_abbrev (id, _, _), _)) ->
      bump "abbrev-skipped";
      let n = string_of_id id in
      if not (List.mem n [ "bits"; "bitvector"; "vector"; "xlen"; "log2_xlen";
                           "xlen_bytes"; "range"; "int"; "atom";
                           (* config-pinned constants, values in nexp_const *)
                           "base_E_enabled"; "regidx_bit_width"; "physaddr_bits";
                           "geilen"; "miselectlen"; "siselectlen";
                           "nfields_range"; "nfields_range_pow2";
                           "num_triggers"; "vlen_exp"; "elen_exp";
                           "cache_block_size_exp";
                           "reservation_set_size_exp"; "asidlen";
                           "vmidlen"; "num_pmp_entries"; "pmp_grain";
                           "hpmcounter_width"; "hpmevent_width"; "max_num_triggers" ]) then
        err loc ("abbrev not in subset: " ^ n);
      Printf.bprintf buf "// skipped abbrev %s (non-type rhs)\n" n
  | DEF_type (TD_aux (TD_abstract (id, _, _), _)) ->
      bump "abstract-skipped"; err loc ("abstract type not in subset: " ^ string_of_id id);
      Printf.bprintf buf "// skipped abstract type %s\n" (string_of_id id)
  | DEF_type (TD_aux (TD_bitfield (id, t, _), _)) ->
      bump "bitfield";
      let w = Option.value (typ_width t) ~default:64 in
      Printf.bprintf buf
        "#[derive(Clone, Copy, PartialEq, Eq, Debug)]\npub struct %s { pub bits: %s }\n\n"
        (rust_type_ident (string_of_id id)) (bits_rust w)
  | DEF_fundef (FD_aux (FD_function (_, tannot, funcls), _)) ->
      let fname = match funcls with FCL_aux (FCL_funcl (fid, _), _) :: _ -> string_of_id fid | [] -> "?" in
      let generic = match Hashtbl.find_opt valspec_ty fname with Some (q, _) -> q <> [] | None -> false in
      if List.mem fname primitives || generic then begin
        bump (if generic then "fundef-generic-skipped" else "fundef-primitive-skipped");
        if generic && not (List.mem fname primitives) then
          err loc ("generic function not in subset (no lowering): " ^ fname);
        Printf.bprintf buf "// skipped %s function: %s\n" (if generic then "generic" else "primitive") fname
      end else begin
      bump "fundef";
      (match funcls with
       | [ FCL_aux (FCL_funcl (fid, Pat_aux (Pat_exp (pat, body), _)), _) ] ->
           let arg_tys, ret_ty =
             match Hashtbl.find_opt valspec_ty (string_of_id fid) with
             | Some (_, Typ_aux (Typ_fn (ats, rt), _)) -> (ats, rt)
             | Some (_, rt) -> ([], rt)
             | None ->
                 (match tannot with
                  | Typ_annot_opt_aux (Typ_annot_opt_some (_, Typ_aux (Typ_fn (ats, rt), _)), _) -> (ats, rt)
                  | Typ_annot_opt_aux (Typ_annot_opt_some (_, rt), _) -> ([], rt)
                  | _ -> ([], Typ_aux (Typ_id (mk_id "unit"), loc)))
           in
           let params =
             match pat with
             | P_aux (P_tuple ps, _) -> List.map pat_rust ps
             | P_aux (P_id _, _) -> [ pat_rust pat ]
             | P_aux (P_lit (L_aux (L_unit, _)), _) -> []
             | _ -> [ pat_rust pat ]
           in
           let sig_params =
             List.mapi (fun i p ->
               let t = try List.nth arg_tys i with _ -> Typ_aux (Typ_id (mk_id "unit"), loc) in
               p ^ ": " ^ rust_typ loc t) params
           in
           if (String.starts_with ~prefix:"compute_" fname
               || String.starts_with ~prefix:"decode_" fname)
              && not (List.exists (fun (_, n, _) -> n = "nova")
                        (Ast_util.get_def_attributes annot)) then
             err loc ("entry function missing $[nova {...}] metadata: " ^ fname);
           let is_entry = List.mem fname !entries in
           let has_ctx_param =
             List.exists (fun p -> String.starts_with ~prefix:"ctx:" p) sig_params in
           let stateful = Hashtbl.mem needs_state fname && not is_entry in
           let sig_params =
             if Hashtbl.mem needs_enables fname
                && not (List.exists (fun p -> String.starts_with ~prefix:"enables:" p) sig_params)
                && not has_ctx_param
             then sig_params @ [ "enables: Enables" ] else sig_params in
           let sig_params =
             if stateful && not has_ctx_param
             then sig_params @ [ "ctx: SysState" ] else sig_params in
           let prev_ctx = !cur_has_ctx and prev_ret = !cur_ret_tuple in
           cur_has_ctx := stateful || has_ctx_param;
           cur_ret_tuple := stateful;
           let body_str = ret_cast ret_ty (exp_rust body) in
           cur_has_ctx := prev_ctx; cur_ret_tuple := prev_ret;
           let body_str =
             if stateful then
               "{ let mut __ctx = ctx; "
               ^ (if has_ctx_param && Hashtbl.mem needs_enables fname
                  then "let enables = ctx.enables; " else "")
               ^ "let __ret = { " ^ body_str
               ^ " }; (__ret, __ctx) }"
             else if is_entry && has_ctx_param then
               "{ let mut __ctx = ctx; let enables = ctx.enables; "
               ^ body_str ^ " }"
             else body_str in
           let ret_str = if stateful
                         then "(" ^ rust_typ loc ret_ty ^ ", SysState)"
                         else rust_typ loc ret_ty in
           Printf.bprintf buf "pub %sfn %s(%s) -> %s {\n    %s\n}\n\n"
             (if fname = "privileged_isa_version_ge"
                 || fname = "num_of_Privileged_ISA_Version"
              then "const " else "")
             (rust_ident (string_of_id fid)) (String.concat ", " sig_params) ret_str body_str
       | _ -> bump "fundef-multiclause"; emit_scattered buf loc fname)
      end
  | DEF_val (VS_aux (VS_val_spec (TypSchm_aux (TypSchm_ts (quant, t), _), id, extern), _)) ->
      Hashtbl.replace valspec_ty (string_of_id id) (quant, t);
      bump (if extern = None then "valspec" else "valspec-extern");
      Printf.bprintf buf "// valspec (primitive/extern, not emitted): %s\n" (string_of_id id)
  | DEF_let (pat, e) ->
      bump "letdef";
      (match pat with
       | P_aux (P_id id, _) when List.mem (string_of_id id)
           [ "xlen"; "log2_xlen"; "xlen_bytes"; "platform_event_selectors";
             "configured_triggers"; "max_num_triggers" ] ->
           Printf.bprintf buf "// %s lowered to enables field\n" (string_of_id id)
       | P_aux (P_typ (t, P_aux (P_id id, _)), _) ->
           let body = exp_rust e in
           let body =
             (* Enum equality in a const: PartialEq is not const,
                matches! is. *)
             match rust_typ loc t with
             | "bool" ->
                 (try
                    let i = Str.search_forward
                      (Str.regexp " == ") body 0 in
                    let lhs = String.sub body 0 i in
                    let rhs = String.sub body (i + 4)
                      (String.length body - i - 4) in
                    let strip s =
                      let s = String.trim s in
                      let s = if String.length s >= 1 && s.[0] = '('
                              then String.sub s 1 (String.length s - 1)
                              else s in
                      if String.length s >= 1
                         && s.[String.length s - 1] = ')'
                      then String.sub s 0 (String.length s - 1) else s in
                    Printf.sprintf "(match %s { %s => true, _ => false })"
                      (strip lhs) (strip rhs)
                  with Not_found -> body)
             | _ -> body in
           if String.length body >= 7
              && (try ignore (Str.search_forward
                        (Str.regexp "\\benables\\b") body 0); true
                  with Not_found -> false)
           then Printf.bprintf buf
                  "pub fn %s(enables: Enables) -> %s { %s }\n\n"
                  (rust_ident (string_of_id id)) (rust_typ loc t) body
           else Printf.bprintf buf "pub const %s: %s = %s;\n\n"
                  (rust_ident (string_of_id id)) (rust_typ loc t) body
       | P_aux (P_id id, _) ->
           (match exp_typ e with
            | Some t ->
                let body = exp_rust e in
                let body =
                  match rust_typ loc t with
                  | "bool" ->
                      (try
                         let i = Str.search_forward
                           (Str.regexp " == ") body 0 in
                         let lhs = String.sub body 0 i in
                         let rhs = String.sub body (i + 4)
                           (String.length body - i - 4) in
                         let strip s =
                           let s = String.trim s in
                           let s = if String.length s >= 1 && s.[0] = '('
                                   then String.sub s 1
                                          (String.length s - 1)
                                   else s in
                           if String.length s >= 1
                              && s.[String.length s - 1] = ')'
                           then String.sub s 0 (String.length s - 1)
                           else s in
                         Printf.sprintf "(match %s { %s => true, _ => false })"
                           (strip lhs) (strip rhs)
                       with Not_found -> body)
                  | _ -> body in
                Printf.bprintf buf "pub const %s: %s = %s;\n\n"
                  (rust_ident (string_of_id id)) (rust_typ loc t) body
            | None -> err loc ("let without type: " ^ string_of_id id))
       | _ -> err loc "unsupported let pattern")
  | DEF_register (DEC_aux (DEC_reg (_, id, _), _)) ->
      bump "register";
      let n = string_of_id id in
      if not (List.mem n ([ "cur_privilege"; "PC"; "nextPC" ]
                          @ sysstate_fields @ cut_registers)) then
        err loc ("register excluded (no SysState field / cut): " ^ n);
      Printf.bprintf buf "// register cut to SysState snapshot: %s\n" n
  | DEF_scattered (SD_aux (sd, _)) ->
      bump "scattered-skipped";
      let what = match sd with
        | SD_function (id, _) -> "scattered function " ^ string_of_id id
        | SD_funcl (FCL_aux (FCL_funcl (id, _), _)) -> "scattered clause of " ^ string_of_id id
        | SD_variant (id, _) -> "scattered union " ^ string_of_id id
        | SD_unioncl (_, Tu_aux (Tu_ty_id (_, cid), _)) -> "union clause " ^ string_of_id cid
        | SD_mapping (id, _) -> "scattered mapping " ^ string_of_id id
        | SD_mapcl (id, _) -> "mapping clause of " ^ string_of_id id
        | SD_enum id -> "scattered enum " ^ string_of_id id
        | SD_enumcl (_, cid) -> "enum clause " ^ string_of_id cid
        | SD_end id -> "scattered end " ^ string_of_id id
        | SD_internal_unioncl_record (id, _, _, _) -> "internal union record " ^ string_of_id id
      in
      (match sd with
       | SD_unioncl _ | SD_enumcl _ | SD_variant _ | SD_enum _ -> ()
       | SD_end id -> emit_scattered buf loc (string_of_id id)
       | SD_funcl (FCL_aux (FCL_funcl (id, _), _))
         when Hashtbl.mem scattered_clauses (string_of_id id)
           || List.mem (string_of_id id) [ "currentlyEnabled"; "hartSupports" ] -> ()
       | SD_function (id, _)
         when Hashtbl.mem scattered_clauses (string_of_id id)
           || List.mem (string_of_id id) [ "currentlyEnabled"; "hartSupports" ] -> ()
       | _ -> err loc ("scattered definition not in subset: " ^ what));
      Printf.bprintf buf "// scattered: %s\n" what
  | DEF_mapdef (MD_aux (MD_mapping (id, _, _), _)) ->
      bump "mapdef-skipped";
      err loc ("mapping not realized/not in subset: " ^ string_of_id id);
      Printf.bprintf buf "// mapping (not emitted): %s\n" (string_of_id id)
  | DEF_overload (id, _) -> bump "overload"; Printf.bprintf buf "// overload %s\n" (string_of_id id)
  | DEF_constraint _ -> bump "constraint"
  | DEF_fixity _ -> bump "fixity"
  | DEF_default _ -> bump "default"
  | DEF_pragma _ -> bump "pragma"
  | DEF_measure _ -> bump "measure"
  | DEF_loop_measures _ -> bump "loop-measures"
  | DEF_impl _ -> bump "impl-skipped"
  | DEF_outcome _ -> bump "outcome-skipped"
  | DEF_instantiation _ -> bump "instantiation-skipped"
  | DEF_internal_mutrec _ -> bump "mutrec-skipped"; err loc "mutual recursion not in subset yet"

let action out_prefix (istate : Interactive.State.istate) =
  let ast = istate.ast in
  let ast =
    match !entries with
    | [] -> ast
    | roots ->
        let root_set = List.fold_left (fun s n -> IdSet.add (mk_id n) s) IdSet.empty roots in
        let cuts = List.fold_left (fun s n -> IdSet.add (mk_id n) s) IdSet.empty primitives in
        let sliced = Callgraph.filter_ast_ids root_set cuts ast in
        Printf.eprintf "rust backend: sliced %d -> %d defs (roots: %s)\n%!"
          (List.length ast.defs) (List.length sliced.defs) (String.concat "," roots);
        sliced
  in
  collect_ctors ast.defs;
  (* Primitive-cut threading: a sliced function needs `enables` if it
     mentions a cut primitive / xlen, or calls a function that does. *)
  let fundefs =
    List.filter_map (fun (DEF_aux (aux, _)) ->
      match aux with
      | DEF_fundef (FD_aux (FD_function (_, _, funcls), _)) ->
          (match funcls with
           | FCL_aux (FCL_funcl (fid, _), _) :: _ ->
               let bodies = List.map (fun (FCL_aux (FCL_funcl (_, pexp), _)) ->
                 match pexp with
                 | Pat_aux (Pat_exp (_, body), _) -> Ast_util.string_of_exp body
                 | Pat_aux (Pat_when (_, guard, body), _) ->
                     Ast_util.string_of_exp guard ^ " "
                     ^ Ast_util.string_of_exp body) funcls in
               Some (string_of_id fid, String.concat " " bodies)
           | _ -> None)
      | _ -> None) ast.defs
    @ Hashtbl.fold (fun name clauses acc ->
        let bodies = List.map (fun (_, guard, body) ->
          (match guard with Some g -> Ast_util.string_of_exp g ^ " " | None -> "")
          ^ Ast_util.string_of_exp body) clauses in
        (name, String.concat " " bodies) :: acc) scattered_clauses [] in
  let cut_ids = [ "currentlyEnabled"; "hartSupports"; "get_sew";
                  "in32BitMode"; "virtual_memory_supported"; "zicfiss_xSSE";
                  "validDoubleRegs"; "xlen"; "log2_xlen"; "xlen_bytes" ] in
  (* State threading: a function needs the SysState snapshot if it
     mentions a snapshot register / cur_privilege / a platform-input
     cut, or calls a function that does. misa alone does not seed
     state (decode encdec guards read it; there it rebuilds from
     Enables), but CSR-path readers get __ctx.misa via propagation. *)
  let state_seed_ids =
    "cur_privilege" :: "PC" :: "nextPC"
    :: [ "get_16_random_bits"; "external_interrupts_pending";
         "supervisor_software_interrupt_pending";
         "machine_software_interrupt_pending";
         "guest_external_interrupts_pending" ]
    @ List.filter (fun n -> n <> "misa") sysstate_fields
    @ cut_registers in
  let mentions def_str id =
    try ignore (Str.search_forward
                  (Str.regexp ("\\b" ^ Str.quote id ^ "\\b")) def_str 0); true
    with Not_found -> false in
  let rec fixpoint () =
    let changed = ref false in
    List.iter (fun (name, def_str) ->
      if not (List.mem name primitives) then begin
        if not (Hashtbl.mem needs_enables name)
           && List.exists (fun id ->
                (List.mem id cut_ids || Hashtbl.mem needs_enables id)
                && mentions def_str id)
                (cut_ids @ List.map fst fundefs) then begin
          Hashtbl.replace needs_enables name (); changed := true
        end;
        if not (Hashtbl.mem needs_state name)
           && List.exists (fun id ->
                (List.mem id state_seed_ids || Hashtbl.mem needs_state id)
                && mentions def_str id)
                (state_seed_ids @ List.map fst fundefs) then begin
          Hashtbl.replace needs_state name (); changed := true
        end
      end) fundefs;
    if !changed then fixpoint () in
  fixpoint ();
  Hashtbl.remove needs_enables "decode_snapshot";
  Hashtbl.remove needs_enables "decode";
  Hashtbl.remove needs_enables "nova_enables";
  Hashtbl.remove needs_state "decode_snapshot";
  Hashtbl.remove needs_state "decode";
  Hashtbl.remove needs_state "nova_enables";
  (* Decode-path mapping functions read cur_privilege/misa only as
     encdec guards; there the Machine pin / Enables misa rebuild
     applies (P1 behaviour), so they must not thread SysState. *)
  Hashtbl.filter_map_inplace (fun name () ->
    if List.mem name [ "snapshot_word"; "snapshot_compressed";
                       "encdec"; "encdec_compressed" ]
       || String.ends_with ~suffix:"_backwards" name
       || String.ends_with ~suffix:"_backwards_matches" name
       || String.ends_with ~suffix:"_forwards" name
       || String.ends_with ~suffix:"_forwards_matches" name
    then None else Some ()) needs_state;
  List.iter (fun (DEF_aux (aux, _)) -> match aux with
    | DEF_val (VS_aux (VS_val_spec (TypSchm_aux (TypSchm_ts (quant, t), _), id, _), _)) ->
        Hashtbl.replace valspec_ty (string_of_id id) (quant, t)
    | _ -> ()) ast.defs;
  let buf = Buffer.create 8192 in
  Buffer.add_string buf
    "// Generated by sail-rust plugin from the Sail phased layer. Do not edit.\n \
     // Regenerate with tools/sail-rust/regen.sh; byte-identity is gated.\n \
     //\n \
     // FP runtime contract (P3): SoftFloat vals lower to exact-runtime\n \
     // calls crate::isa::pure::<snake_case> with these signatures\n \
     // (rm/fflags u8; H u16; S/W u32; D/L u64; first result is fflags):\n \
     //   pub fn riscv_f16_add(u8, u16, u16) -> (u8, u16)\n \
     //   pub fn riscv_f16_sub(u8, u16, u16) -> (u8, u16)\n \
     //   pub fn riscv_f16_mul(u8, u16, u16) -> (u8, u16)\n \
     //   pub fn riscv_f16_div(u8, u16, u16) -> (u8, u16)\n \
     //   pub fn riscv_f32_add(u8, u32, u32) -> (u8, u32)\n \
     //   pub fn riscv_f32_sub(u8, u32, u32) -> (u8, u32)\n \
     //   pub fn riscv_f32_mul(u8, u32, u32) -> (u8, u32)\n \
     //   pub fn riscv_f32_div(u8, u32, u32) -> (u8, u32)\n \
     //   pub fn riscv_f64_add(u8, u64, u64) -> (u8, u64)\n \
     //   pub fn riscv_f64_sub(u8, u64, u64) -> (u8, u64)\n \
     //   pub fn riscv_f64_mul(u8, u64, u64) -> (u8, u64)\n \
     //   pub fn riscv_f64_div(u8, u64, u64) -> (u8, u64)\n \
     //   pub fn riscv_f16_mul_add(u8, u16, u16, u16) -> (u8, u16)\n \
     //   pub fn riscv_f32_mul_add(u8, u32, u32, u32) -> (u8, u32)\n \
     //   pub fn riscv_f64_mul_add(u8, u64, u64, u64) -> (u8, u64)\n \
     //   pub fn riscv_f16_sqrt(u8, u16) -> (u8, u16)\n \
     //   pub fn riscv_f32_sqrt(u8, u32) -> (u8, u32)\n \
     //   pub fn riscv_f64_sqrt(u8, u64) -> (u8, u64)\n \
     //   pub fn riscv_f16_to_i32(u8, u16) -> (u8, u32)\n \
     //   pub fn riscv_f16_to_ui32(u8, u16) -> (u8, u32)\n \
     //   pub fn riscv_i32_to_f16(u8, u32) -> (u8, u16)\n \
     //   pub fn riscv_ui32_to_f16(u8, u32) -> (u8, u16)\n \
     //   pub fn riscv_f16_to_i64(u8, u16) -> (u8, u64)\n \
     //   pub fn riscv_f16_to_ui64(u8, u16) -> (u8, u64)\n \
     //   pub fn riscv_i64_to_f16(u8, u64) -> (u8, u16)\n \
     //   pub fn riscv_ui64_to_f16(u8, u64) -> (u8, u16)\n \
     //   pub fn riscv_f32_to_i32(u8, u32) -> (u8, u32)\n \
     //   pub fn riscv_f32_to_ui32(u8, u32) -> (u8, u32)\n \
     //   pub fn riscv_i32_to_f32(u8, u32) -> (u8, u32)\n \
     //   pub fn riscv_ui32_to_f32(u8, u32) -> (u8, u32)\n \
     //   pub fn riscv_f32_to_i64(u8, u32) -> (u8, u64)\n \
     //   pub fn riscv_f32_to_ui64(u8, u32) -> (u8, u64)\n \
     //   pub fn riscv_i64_to_f32(u8, u64) -> (u8, u32)\n \
     //   pub fn riscv_ui64_to_f32(u8, u64) -> (u8, u32)\n \
     //   pub fn riscv_f64_to_i32(u8, u64) -> (u8, u32)\n \
     //   pub fn riscv_f64_to_ui32(u8, u64) -> (u8, u32)\n \
     //   pub fn riscv_i32_to_f64(u8, u32) -> (u8, u64)\n \
     //   pub fn riscv_ui32_to_f64(u8, u32) -> (u8, u64)\n \
     //   pub fn riscv_f64_to_i64(u8, u64) -> (u8, u64)\n \
     //   pub fn riscv_f64_to_ui64(u8, u64) -> (u8, u64)\n \
     //   pub fn riscv_i64_to_f64(u8, u64) -> (u8, u64)\n \
     //   pub fn riscv_ui64_to_f64(u8, u64) -> (u8, u64)\n \
     //   pub fn riscv_f16_to_f32(u8, u16) -> (u8, u32)\n \
     //   pub fn riscv_f16_to_f64(u8, u16) -> (u8, u64)\n \
     //   pub fn riscv_f32_to_f64(u8, u32) -> (u8, u64)\n \
     //   pub fn riscv_f32_to_f16(u8, u32) -> (u8, u16)\n \
     //   pub fn riscv_f64_to_f16(u8, u64) -> (u8, u16)\n \
     //   pub fn riscv_f64_to_f32(u8, u64) -> (u8, u32)\n \
     //   pub fn riscv_f16_lt(u16, u16) -> (u8, bool)\n \
     //   pub fn riscv_f16_lt_quiet(u16, u16) -> (u8, bool)\n \
     //   pub fn riscv_f16_le(u16, u16) -> (u8, bool)\n \
     //   pub fn riscv_f16_le_quiet(u16, u16) -> (u8, bool)\n \
     //   pub fn riscv_f16_eq(u16, u16) -> (u8, bool)\n \
     //   pub fn riscv_f32_lt(u32, u32) -> (u8, bool)\n \
     //   pub fn riscv_f32_lt_quiet(u32, u32) -> (u8, bool)\n \
     //   pub fn riscv_f32_le(u32, u32) -> (u8, bool)\n \
     //   pub fn riscv_f32_le_quiet(u32, u32) -> (u8, bool)\n \
     //   pub fn riscv_f32_eq(u32, u32) -> (u8, bool)\n \
     //   pub fn riscv_f64_lt(u64, u64) -> (u8, bool)\n \
     //   pub fn riscv_f64_lt_quiet(u64, u64) -> (u8, bool)\n \
     //   pub fn riscv_f64_le(u64, u64) -> (u8, bool)\n \
     //   pub fn riscv_f64_le_quiet(u64, u64) -> (u8, bool)\n \
     //   pub fn riscv_f64_eq(u64, u64) -> (u8, bool)\n \
     //   pub fn riscv_f16_round_to_int(u8, u16, bool) -> (u8, u16)\n \
     //   pub fn riscv_f32_round_to_int(u8, u32, bool) -> (u8, u32)\n \
     //   pub fn riscv_f64_round_to_int(u8, u64, bool) -> (u8, u64)\n \
     \n\

     #[ratchet::cl_pure]
     #[allow(dead_code, non_snake_case, non_camel_case_types, non_upper_case_globals, unused_variables, unused_mut, unused_braces, unused_parens, unreachable_patterns, unreachable_code, clippy::all)]\n\
     pub mod pure {\n\
     #[allow(dead_code)]\n\
     fn carryless_mul(a: u64, b: u64) -> u128 {\n\
     \x20   let mut result: u128 = 0;\n\
     \x20   let mut i: u32 = 0;\n\
     \x20   while i < 64 {\n\
     \x20       if ((a.wrapping_shr(i)) & 1) == 1 { result ^= (b as u128).wrapping_shl(i); }\n\
     \x20       i = i.wrapping_add(1);\n\
     \x20   }\n\
     \x20   result\n}\
     #[allow(dead_code)]\n\
     fn carryless_mulr(a: u64, b: u64) -> u64 {\n\
     \x20   let mut result: u64 = 0;\n\
     \x20   let mut i: u32 = 0;\n\
     \x20   while i < 64 {\n\
     \x20       if ((a.wrapping_shr(i)) & 1) == 1 { result ^= b.wrapping_shr(63u32.wrapping_sub(i)); }\n\
     \x20       i = i.wrapping_add(1);\n\
     \x20   }\n\
     \x20   result\n}\
     #[allow(dead_code)]\n\
     fn reverse_bits64(x: u64) -> u64 {\n\
     \x20   let mut result: u64 = 0;\n\
     \x20   let mut i: u32 = 0;\n\
     \x20   while i < 64 {\n\
     \x20       result |= ((x.wrapping_shr(i)) & 1).wrapping_shl(63u32.wrapping_sub(i));\n\
     \x20       i = i.wrapping_add(1);\n\
     \x20   }\n\
     \x20   result\n}\
     #[allow(dead_code)]\n\
     fn brev8(x: u64) -> u64 { reverse_bits64(x).swap_bytes() }\n\
     #[allow(dead_code)]\n\
     fn update_subrange_bits(v: u64, hi: i128, lo: i128, x: u64) -> u64 {\n\
     \x20   let mask = (((1u128.wrapping_shl((hi as u32).wrapping_add(1))).wrapping_sub(1))\n\
     \x20       ^ ((1u128.wrapping_shl(lo as u32)).wrapping_sub(1))) as u64;\n\
     \x20   (v & !mask) | (x.wrapping_shl(lo as u32) & mask)\n\
     }\n\
     #[allow(dead_code)]\n\
     fn getbyte(x: u64, i: i128) -> u8 {\n\
     \x20   ((x.wrapping_shr(((8i128).wrapping_mul(i)) as u32)) & 0xff) as u8\n\
     }\n\     #[allow(dead_code)]\n\
     fn rederive_enables(enables: Enables, ctx: SysState) -> Enables {\n\
     \x20   // currentlyEnabled re-derived from post-misa-write state\n\
     \x20   // (misa / FS / VS / menvcfg.DTE), mirroring the Sail\n\
     \x20   // currentlyEnabled clauses for the fields they gate.\n\
     \x20   let mut en = enables;\n\
     \x20   let hs = en.hs;\n\
     \x20   let misa = ctx.misa.bits;\n\
     \x20   let virt = ctx.priv_ == Priv::PrivVu || ctx.priv_ == Priv::PrivVs;\n\
     \x20   let fs_on = (ctx.mstatus.bits.wrapping_shr(13)) & 3 != 0\n\
     \x20       && (!virt || (ctx.vsstatus.bits.wrapping_shr(13)) & 3 != 0);\n\
     \x20   let vs_on = (ctx.mstatus.bits.wrapping_shr(9)) & 3 != 0\n\
     \x20       && (!virt || (ctx.vsstatus.bits.wrapping_shr(9)) & 3 != 0);\n\
     \x20   let c = &mut en.cur;\n\
     \x20   c.a = hs.a && ((misa.wrapping_shr(0)) & 1 == 1); c.b = hs.b && ((misa.wrapping_shr(1)) & 1 == 1);\n\
     \x20   c.c = hs.c && ((misa.wrapping_shr(2)) & 1 == 1); c.m = hs.m && ((misa.wrapping_shr(12)) & 1 == 1);\n\
     \x20   c.s = hs.s && ((misa.wrapping_shr(18)) & 1 == 1) && c.zicsr;\n\
     \x20   c.u = hs.u && ((misa.wrapping_shr(20)) & 1 == 1) && c.zicsr;\n\
     \x20   c.f = hs.f && ((misa.wrapping_shr(5)) & 1 == 1) && c.zicsr && fs_on;\n\
     \x20   c.d = hs.d && ((misa.wrapping_shr(3)) & 1 == 1) && c.f;\n\
     \x20   c.zfh = hs.zfh && c.f;\n\
     \x20   c.zfhmin = (hs.zfhmin && c.f) || c.zfh;\n\
     \x20   c.zfa = hs.zfa && c.f;\n\
     \x20   c.zca = hs.zca && (c.c || !hs.c);\n\
     \x20   c.zcb = hs.zcb && c.zca;\n\
     \x20   c.zcd = hs.zcd && c.d && c.zca && (c.c || !hs.c);\n\
     \x20   c.zcf = hs.zcf && c.f && c.zca && (c.c || !hs.c);\n\
     \x20   c.zcmop = hs.zcmop && c.zca;\n\
     \x20   c.zba = hs.zba || c.b; c.zbb = hs.zbb || c.b;\n\
     \x20   c.zbs = hs.zbs || c.b; c.zmmul = hs.zmmul || c.m;\n\
     \x20   c.zaamo = hs.zaamo || c.a; c.zalrsc = hs.zalrsc || c.a;\n\
     \x20   c.zabha = hs.zabha && c.zaamo;\n\
     \x20   c.zacas = hs.zacas && c.zaamo;\n\
     \x20   c.ziccamoa = hs.ziccamoa && c.zaamo;\n\
     \x20   c.ziccamoc = hs.ziccamoc && c.zacas;\n\
     \x20   c.svbare = hs.svbare && c.s; c.sv39 = hs.sv39 && c.s;\n\
     \x20   c.sv48 = hs.sv48 && c.s; c.sv57 = hs.sv57 && c.s;\n\
     \x20   c.svnapot = hs.svnapot && c.sv39;\n\
     \x20   c.svpbmt = hs.svpbmt && c.sv39;\n\
     \x20   c.svrsw60t59b = hs.svrsw60t59b && c.sv39;\n\
     \x20   c.svukte = hs.svukte && c.sv39;\n\
     \x20   c.ssccptr = hs.ssccptr && c.sv39;\n\
     \x20   c.svvptc = hs.svvptc && c.sv39;\n\
     \x20   c.h = hs.h && ((misa.wrapping_shr(7)) & 1 == 1) && ((misa.wrapping_shr(8)) & 1 == 1) && c.s && c.sv39;\n\
     \x20   c.shcounterenw = hs.shcounterenw && c.h;\n\
     \x20   c.shgatpa = hs.shgatpa && c.h;\n\
     \x20   c.shtvala = hs.shtvala && c.h;\n\
     \x20   c.shvsatpa = hs.shvsatpa && c.h;\n\
     \x20   c.shvstvala = hs.shvstvala && c.h;\n\
     \x20   c.shvstvecd = hs.shvstvecd && c.h;\n\
     \x20   c.sscounterenw = hs.sscounterenw && c.s;\n\
     \x20   c.sstvala = hs.sstvala && c.s;\n\
     \x20   c.sstvecd = hs.sstvecd && c.s;\n\
     \x20   c.ssu64xl = hs.ssu64xl && c.s;\n\
     \x20   c.ssstrict = hs.ssstrict && c.s;\n\
     \x20   c.ssdbltrp = hs.ssdbltrp && c.s\n\
     \x20       && (ctx.menvcfg.bits.wrapping_shr(59)) & 1 == 1;\n\
     \x20   c.zve32x = hs.zve32x && c.zvl32b && c.zicsr && vs_on;\n\
     \x20   c.zve32f = hs.zve32f && c.zve32x && c.f;\n\
     \x20   c.zve64x = hs.zve64x && c.zve32x;\n\
     \x20   c.zve64f = hs.zve64f && c.zve64x && c.zve32f;\n\
     \x20   c.zve64d = hs.zve64d && c.zve64f && c.d;\n\
     \x20   c.v = hs.v && ((misa.wrapping_shr(21)) & 1 == 1) && c.zvl128b && c.zve64d;\n\
     \x20   c.zvfhmin = (hs.zvfhmin && c.zve32f) || c.zvfh;\n\
     \x20   en.vm = c.sv32 || c.sv39 || c.sv48 || c.sv57;\n\
     \x20   en\n\
     }\n\
     #[allow(dead_code)]\n\
     fn lowest_index_of64(x: u128, b: u128, n: i128) -> Option<i128> {\n\
     \x20   let mut i: i128 = 0;\n\
     \x20   while i < n {\n\
     \x20       if ((x.wrapping_shr(i as u32)) & 1) == b { return Some(i); }\n\
     \x20       i = i.wrapping_add(1);\n\
     \x20   }\n\
     \x20   None\n\
     }\n\
     #[allow(dead_code)]\n\
     fn highest_index_of64(x: u128, b: u128, n: i128) -> Option<i128> {\n\
     \x20   let mut i: i128 = n.wrapping_sub(1);\n\
     \x20   while i >= 0 {\n\
     \x20       if ((x.wrapping_shr(i as u32)) & 1) == b { return Some(i); }\n\
     \x20       i = i.wrapping_sub(1);\n\
     \x20   }\n\
     \x20   None\n\
     }\n\n";
  (* Scattered unions/enums (instruction, extension, ...) as Rust enums. *)
  let scattered_types =
    List.sort_uniq String.compare (List.map fst !scattered_ctors) in
  List.iter (fun tname ->
    if not (Hashtbl.mem type_names tname) then begin
      let ctors =
        List.filter_map (fun (t, c) -> if t = tname then Some c else None)
          !scattered_ctors in
      let seen = Hashtbl.create 64 in
      Printf.bprintf buf
        "#[derive(Clone, Copy, PartialEq, Eq, Debug)]\npub enum %s {\n"
        (rust_type_ident tname);
      List.iter (fun (cid, payload) ->
        if not (Hashtbl.mem seen cid) then begin
          Hashtbl.replace seen cid ();
          Printf.bprintf buf "    %s%s,\n" (rust_ident cid) payload
        end) (List.rev ctors);
      Printf.bprintf buf "}\n\n"
    end) scattered_types;
  List.iter (def_rust buf) ast.defs;
  Buffer.add_string buf "}\n";
  Hashtbl.iter (fun k v -> Printf.eprintf "rust backend stat %s = %d\n" k v) stats;
  (match !errors with
   | [] -> ()
   | es ->
       Printf.eprintf "rust backend LINT ERRORS (%d):\n%s\n%!" (List.length es) (String.concat "\n" (List.rev es));
       failwith "sail-rust subset lint failed");
  let path = (Option.value out_prefix ~default:"out") ^ ".rs" in
  let oc = open_out path in
  output_string oc (Buffer.contents buf);
  close_out oc;
  Printf.eprintf "rust backend: wrote %s (%d bytes)\n%!" path (Buffer.length buf)

let () =
  ignore
    (Target.register ~name:"rust" ~flag:"rust"
       ~description:"invoke the Sail rust target (P1 exploration)"
       ~options:[ (Flag.create "rust-entry", Arg.String (fun s -> entries := String.split_on_char ',' s), "<names> comma-separated entry functions; slice AST to reachable defs") ]
       ~rewrites:[ ("realize_mappings", []); ("mapping_patterns", []) ]
       action)
