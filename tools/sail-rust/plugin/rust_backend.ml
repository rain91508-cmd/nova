(* Sail -> Rust backend plugin (Nova P1).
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
    "dec_str"; "undefined_Privilege"; "update_subrange_bits"; "getbyte" ]
let outcome_ctor : (string, string) Hashtbl.t = Hashtbl.create 32
let outcome_type : (string, string) Hashtbl.t = Hashtbl.create 32
let needs_enables : (string, unit) Hashtbl.t = Hashtbl.create 64
let scattered_ctors : (string * (string * string)) list ref = ref []
let variant_fields n =
  if n = 1 then [ "value" ] else List.init n (fun i -> "f" ^ string_of_int i)
let type_names : (string, unit) Hashtbl.t = Hashtbl.create 64

let rust_ident s =
  match s with
  | "type" | "match" | "ref" | "move" | "box" | "loop" | "where" | "async" | "await" | "dyn" | "impl" | "trait" | "in" | "mut" | "pub" | "fn" | "let" | "self" | "Self" | "super" | "crate" | "mod" | "use" | "const" | "static" | "unsafe" | "extern" | "true" | "false" -> s ^ "_"
  | _ ->
      let s = if String.starts_with ~prefix:"(operator " s then String.sub s 10 (String.length s - 11) else s in
      let s = match s with "<_s" -> "lt_signed_op" | ">_s" -> "gt_signed_op" | "<=_s" -> "le_signed_op" | ">=_s" -> "ge_signed_op" | "<_u" -> "lt_unsigned_op" | ">_u" -> "gt_unsigned_op" | "<=_u" -> "le_unsigned_op" | ">=_u" -> "ge_unsigned_op" | _ -> s in
      String.map (fun c -> if c = '\'' || c = '.' || c = '-' || c = '#' || c = ' ' then '_' else c) s

(* Type names are PascalCased: the cl_pure macro only recognises
   Type::Variant paths with a capitalised type segment. *)
let rust_type_ident s =
  let s = rust_ident s in
  String.concat "" (List.map (fun part ->
    if part = "" then "" else
    String.make 1 (Char.uppercase_ascii part.[0])
    ^ String.sub part 1 (String.length part - 1))
    (String.split_on_char '_' s))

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
let mask n = if n >= 128 then "u128::MAX" else if n >= 64 then "0xffffffffffffffffu128" else Printf.sprintf "0x%Lxu128" (Int64.pred (Int64.shift_left 1L n))

let rec rust_typ loc = function
  | Typ_aux (Typ_id id, _) -> (
      match string_of_id id with
      | "bool" -> "bool" | "unit" -> "()" | "int" -> "i128" | "nat" -> "i128" | "atom" -> "i128"
      | "string" -> err loc "string type excluded"; "()"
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
      | "list", _ -> err loc "list type excluded"; "()"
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
  | L_aux (L_string _, l) -> err loc "string literal excluded"; ignore l; "()"
  | L_aux (L_real _, _) -> err loc "real literal excluded"; "()"

let rec pat_rust = function
  | P_aux (P_id id, _) ->
      let n = string_of_id id in
      (match Hashtbl.find_opt ctor_type n with
       | Some "option" -> rust_ident n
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
                   | Some "option" -> rust_ident c
                   | Some t -> rust_type_ident t ^ "::" ^ rust_ident c
                   | None -> rust_ident c) in
      ignore loc;
      let ps = match ps with
        | [ P_aux (P_tuple ps', _) ] -> ps'
        | _ -> ps in
      (match ps with
       | [] -> qual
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


let rec exp_rust e =
  let E_aux (aux, (loc, _)) = e in
  match aux with
  | E_id id ->
      let s = string_of_id id in
      if Hashtbl.mem register_names s && s <> "cur_privilege" && s <> "misa"
      then err loc ("register read excluded: " ^ s);
      (match s with
       | "xlen" -> "enables.xlen"
       | "log2_xlen" -> "(if enables.xlen == 32 { 5i128 } else { 6i128 })"
       | "xlen_bytes" -> "(if enables.xlen == 32 { 4i128 } else { 8i128 })"
       | "base_E_enabled" -> "false"
       | "max_index_eew_exp" -> "6i128"
       | "cur_privilege" -> "Privilege::Machine"
       | "misa" -> "Misa { bits: (((enables.c as u64).wrapping_shl(2)) | ((enables.f as u64).wrapping_shl(5)) | ((enables.d as u64).wrapping_shl(3)) | ((enables.m as u64).wrapping_shl(12)) | ((enables.a as u64).wrapping_shl(0)) | ((enables.s as u64).wrapping_shl(18)) | ((enables.u as u64).wrapping_shl(20)) | ((enables.h as u64).wrapping_shl(7)) | ((enables.v as u64).wrapping_shl(21)) | ((enables.b as u64).wrapping_shl(1)) | (1u64.wrapping_shl(8))) }"
       | _ -> (match Hashtbl.find_opt outcome_ctor s with
               | Some k -> k
               | None -> (match Hashtbl.find_opt ctor_type s with
                          | Some "option" -> rust_ident s
                          | Some t -> rust_type_ident t ^ "::" ^ rust_ident s
                          | None -> rust_ident s)))
  | E_lit lit -> lit_rust loc lit
  | E_typ (_, e) -> exp_rust e
  | E_tuple es -> "(" ^ String.concat ", " (List.map exp_rust es) ^ ")"
  | E_vector es -> "[" ^ String.concat ", " (List.map exp_rust (List.rev es)) ^ "]"
  | E_field (e, id) -> Printf.sprintf "(%s).%s" (exp_rust e) (rust_ident (string_of_id id))
  | E_struct (_, fexps) ->
      (* struct name from result type annotation *)
      let name = match exp_typ e with Some (Typ_aux (Typ_id id, _)) -> rust_type_ident (string_of_id id) | _ -> (err loc "anonymous struct literal"; "UnknownStruct") in
      name ^ " { " ^ String.concat ", " (List.map (fun (FE_aux (FE_fexp (id, fe), _)) -> rust_ident (string_of_id id) ^ ": " ^ exp_rust fe) fexps) ^ " }"
  | E_if (c, t, f) -> Printf.sprintf "(if %s { %s } else { %s })" (exp_rust c) (exp_rust t) (exp_rust f)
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
  | E_assign (lexp, v) -> lexp_rust lexp ^ " = " ^ exp_rust v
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
  | E_return e -> "return " ^ exp_rust e
  | E_assert (c, _) -> Printf.sprintf "{ assert!(%s); () }" (exp_rust c)
  | E_sizeof n -> (match nexp_const loc n with Some v -> string_of_int v | None -> "0")
  | E_app (id, args) -> app_rust loc e (string_of_id id) args
  | E_vector_append (a, b) -> app_rust loc e "append_bits" [ a; b ]
  | E_list _ -> err loc "list excluded"; "()"
  | E_cons _ -> err loc "list cons excluded"; "()"
  | E_throw _ -> err loc "exception throw excluded"; "()"
  | E_try _ -> err loc "try excluded"; "()"
  | E_undef -> err loc "undefined excluded"; "()"
  | E_ref id -> err loc ("register/ref read excluded: " ^ string_of_id id); "()"
  | E_config _ -> err loc "config access excluded (pin at generation)"; "()"
  | E_exit _ -> err loc "exit excluded"; "()"
  | E_loop _ -> err loc "while/until loop not in subset yet"; "()"
  | E_struct_update (e, fexps) ->
      Printf.sprintf "{ let mut __s = %s; %s __s }" (exp_rust e)
        (String.concat " " (List.map (fun (FE_aux (FE_fexp (id, fe), _)) ->
           Printf.sprintf "__s.%s = %s;" (rust_ident (string_of_id id)) (exp_rust fe)) fexps))
  | E_internal_plet (p, v, body) -> Printf.sprintf "{ let %s = %s; %s }" (pat_rust p) (exp_rust v) (exp_rust body)
  | E_internal_return e -> "return " ^ exp_rust e
  | E_internal_value _ -> err loc "internal value excluded"; "()"
  | E_internal_assume (_, e) -> exp_rust e
  | E_constraint _ -> "()"

and stmt_rust e =
  match e with
  | E_aux (E_assign _, _) | E_aux (E_for _, _) | E_aux (E_assert _, _) -> exp_rust e
  | _ -> exp_rust e

and lexp_rust = function
  | LE_aux (LE_id id, _) -> rust_ident (string_of_id id)
  | LE_aux (LE_typ (_, id), _) -> rust_ident (string_of_id id)
  | LE_aux (LE_field (le, id), _) -> lexp_rust le ^ "." ^ rust_ident (string_of_id id)
  | LE_aux (LE_vector (le, idx), _) -> Printf.sprintf "%s[%s as usize]" (lexp_rust le) (exp_rust idx)
  | LE_aux (_, (loc, _)) -> err loc "unsupported lexp (register write?)"; "_"

and app_rust loc whole name args =
  let name = if String.starts_with ~prefix:"(operator " name then String.sub name 10 (String.length name - 11) else name in
  let a = if List.mem name [ "internal_error"; "reserved_behavior"; "dec_str" ]
          then [] else List.map exp_rust args in
  let bin op = match a with [ x; y ] -> Printf.sprintf "(%s %s %s)" x op y | _ -> err loc (name ^ " arity"); "()" in
  let meth m = match a with [ x; y ] -> Printf.sprintf "(%s).%s(%s)" x m y | _ -> err loc (name ^ " arity"); "()" in
  match name with
  | "add_vec" | "add_bits" | "+" -> meth "wrapping_add"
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
  | "lt_signed" | "<_s" -> (match a with [ x; y ] -> Printf.sprintf "((%s as i64) < (%s as i64))" x y | _ -> "()")
  | "le_signed" | "<=_s" -> (match a with [ x; y ] -> Printf.sprintf "((%s as i64) <= (%s as i64))" x y | _ -> "()")
  | "gt_signed" | ">_s" -> (match a with [ x; y ] -> Printf.sprintf "((%s as i64) > (%s as i64))" x y | _ -> "()")
  | "ge_signed" | ">=_s" -> (match a with [ x; y ] -> Printf.sprintf "((%s as i64) >= (%s as i64))" x y | _ -> "()")
  | "lt_unsigned" | "<_u" -> bin "<"
  | "le_unsigned" | "<=_u" -> bin "<="
  | "gt_unsigned" | ">_u" -> bin ">"
  | "ge_unsigned" | ">=_u" -> bin ">="
  | "add_int" | "add_atom" -> meth "wrapping_add"
  | "mult_int" | "mult_atom" -> meth "wrapping_mul"
  | "negate" | "negate_atom" -> (match a with [ x ] -> Printf.sprintf "(((%s) as i128).wrapping_neg())" x | _ -> "()")
  | "pow2" -> (match a with [ x ] -> Printf.sprintf "(1i128.wrapping_shl((%s) as u32))" x | _ -> "()")
  | "quot_round_zero" | "tdiv_int" -> (match a with [ x; y ] -> Printf.sprintf "((%s).wrapping_div(%s))" x y | _ -> "()")
  | "rem_round_zero" | "tmod_int" -> (match a with [ x; y ] -> Printf.sprintf "((%s).wrapping_rem(%s))" x y | _ -> "()")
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
  | "ones" | "sail_ones" -> (match Option.bind (exp_typ whole) typ_width with Some w -> Printf.sprintf "(%s as %s)" (mask w) (bits_rust w) | None -> "u64::MAX")
  | "sign_extend" | "sail_sign_extend" ->
      (match (List.rev a, List.rev args) with
       | x :: _, arg :: _ ->
           let wi = Option.bind (exp_typ arg) typ_width |> Option.value ~default:64 in
           let wo = Option.bind (exp_typ whole) typ_width |> Option.value ~default:64 in
           if wi >= wo then x
           else Printf.sprintf "(((((%s as %s).wrapping_shl(%d)) as %s).wrapping_shr(%d)) as %s)" x (bits_rust wo) (wo - wi) (signed_rust wo) (wo - wi) (bits_rust wo)
       | _ -> "()")
  | "zero_extend" | "sail_zero_extend" ->
      (match List.rev a with
       | x :: _ ->
           let wo = Option.bind (exp_typ whole) typ_width |> Option.value ~default:64 in
           Printf.sprintf "(%s as %s)" x (bits_rust wo)
       | _ -> "()")
  | "vector_access" | "access_vec" | "bitvector_access" | "plain_vector_access" ->
      (match (a, args) with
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
           Printf.sprintf "(((((%s) as u128).wrapping_shr((%s) as u32)) & ((1u128.wrapping_shl((((%s).wrapping_sub(%s)).wrapping_add(1i128)) as u32)).wrapping_sub(1))) as %s)" x lo hi lo (bits_rust w)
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
           Printf.sprintf "((((%s as %s).wrapping_shl(%d)) as i64).wrapping_shr(%d)) as i128" x (bits_rust 64) (64 - wi) (64 - wi)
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
  | "internal_error" -> "panic!(\"sail internal_error\")"
  | "reserved_behavior" -> "panic!(\"sail reserved_behavior\")"
  | "dec_str" -> "\"\""
  | "undefined_Privilege" -> "Privilege::Machine"
  | "getbyte" -> (match a with [ x; i ] -> Printf.sprintf "getbyte(%s, %s)" x i | _ -> "()")
  | "update_subrange_bits" ->
      (match a with
       | [ v; hi; lo; x ] ->
           Printf.sprintf "update_subrange_bits(%s, %s, %s, %s)" v hi lo x
       | _ -> "()")
  | "neq_anything" -> bin "!="
  | "__id" -> (match a with [ x ] -> x | _ -> "()")
  | "get_sew" -> "enables.sew"
  | "in32BitMode" -> "(enables.xlen == 32)"
  | "virtual_memory_supported" -> "enables.vm"
  | "zicfiss_xSSE" -> "enables.zicfiss"
  | "validDoubleRegs" -> "(!(enables.zdinx && enables.xlen == 32))"
  | "currentlyEnabled" | "hartSupports" ->
      (match args with
       | [ E_aux (E_id id, _) ] ->
           let ext = string_of_id id in
           let field = String.lowercase_ascii
             (if String.starts_with ~prefix:"Ext_" ext
              then String.sub ext 4 (String.length ext - 4) else ext) in
           let known = [ "m"; "a"; "f"; "d"; "c"; "b"; "v"; "s"; "u"; "h";
             "zca"; "zcb"; "zcd"; "zcf"; "zcmop"; "zba"; "zbb"; "zbc"; "zbs";
             "zbkb"; "zbkc"; "zbkx"; "zkne"; "zknd"; "zknh"; "zksed"; "zksh";
             "zicond"; "zicsr"; "zifencei"; "zimop"; "zfa"; "zfh"; "zfhmin";
             "zfbfmin"; "zicbom"; "zicbop"; "zicboz"; "zicfilp"; "zicfiss";
             "zmmul"; "zalrsc"; "svinval"; "zve32x"; "zvfh"; "zfinx";
             "zdinx"; "zhinx"; "zhinxmin" ] in
           "enables." ^ (if List.mem field known then field else "other")
       | _ -> err loc (name ^ " cut needs a literal extension"); "enables.other")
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
           let qual = if t = "option" then rust_ident name
                      else rust_type_ident t ^ "::" ^ rust_ident name in
           (match args with
            | [] -> qual
            | [ E_aux (E_lit (L_aux (L_unit, _)), _) ] -> qual
            | _ when qual = "Some" -> qual ^ "(" ^ String.concat ", " a ^ ")"
            | _ -> qual ^ " { " ^ String.concat ", "
                     (List.map2 (fun f x -> f ^ ": " ^ x)
                        (variant_fields (List.length a)) a) ^ " }")
       | None ->
           bump ("app:" ^ name);
           let a = match args with
             | [ E_aux (E_lit (L_aux (L_unit, _)), _) ] -> []
             | _ -> a in
           let extra = if Hashtbl.mem needs_enables name then
               (if a = [] then "enables" else ", enables") else "" in
           rust_ident name ^ "(" ^ String.concat ", " a ^ extra ^ ")"))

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
        List.iter (fun (Tu_aux (Tu_ty_id (_, cid), _)) -> Hashtbl.replace ctor_type (string_of_id cid) (string_of_id id)) unions;
        (match unions with
         | [ Tu_aux (Tu_ty_id (t1, c1), _); Tu_aux (Tu_ty_id (t2, c2), _) ]
           when String.starts_with ~prefix:"Ok" (string_of_id c1)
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
        List.iter (fun (cid, _) -> Hashtbl.replace ctor_type (string_of_id cid) (string_of_id id)) ctors
    | DEF_type (TD_aux (TD_record (id, _, _, _), _)) -> Hashtbl.replace type_names (string_of_id id) ()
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
    | _ -> ()) defs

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
      if List.mem (string_of_id id) [ "option"; "exception" ] then begin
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
                           "nfields_range"; "nfields_range_pow2" ]) then
        err loc ("abbrev not in subset: " ^ n);
      Printf.bprintf buf "// skipped abbrev %s (non-type rhs)\n" n
  | DEF_type (TD_aux (TD_abstract (id, _, _), _)) ->
      bump "abstract-skipped"; err loc ("abstract type not in subset: " ^ string_of_id id);
      Printf.bprintf buf "// skipped abstract type %s\n" (string_of_id id)
  | DEF_type (TD_aux (TD_bitfield (id, _, _), _)) ->
      bump "bitfield-skipped"; err loc ("bitfield type not in subset: " ^ string_of_id id)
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
           let sig_params =
             if Hashtbl.mem needs_enables fname
                && not (List.exists (fun p -> String.starts_with ~prefix:"enables:" p) sig_params)
             then sig_params @ [ "enables: Enables" ] else sig_params in
           Printf.bprintf buf "pub fn %s(%s) -> %s {\n    %s\n}\n\n"
             (rust_ident (string_of_id fid)) (String.concat ", " sig_params) (rust_typ loc ret_ty) (exp_rust body)
       | _ -> bump "fundef-multiclause"; err loc "multi-clause function not in subset yet (scattered clauses need clause dispatch)")
      end
  | DEF_val (VS_aux (VS_val_spec (TypSchm_aux (TypSchm_ts (quant, t), _), id, extern), _)) ->
      Hashtbl.replace valspec_ty (string_of_id id) (quant, t);
      bump (if extern = None then "valspec" else "valspec-extern");
      Printf.bprintf buf "// valspec (primitive/extern, not emitted): %s\n" (string_of_id id)
  | DEF_let (pat, e) ->
      bump "letdef";
      (match pat with
       | P_aux (P_id id, _) when List.mem (string_of_id id)
           [ "xlen"; "log2_xlen"; "xlen_bytes"; "platform_event_selectors" ] ->
           Printf.bprintf buf "// %s lowered to enables field\n" (string_of_id id)
       | P_aux (P_typ (t, P_aux (P_id id, _)), _) ->
           Printf.bprintf buf "pub const %s: %s = %s;\n\n"
             (rust_ident (string_of_id id)) (rust_typ loc t) (exp_rust e)
       | P_aux (P_id id, _) ->
           (match exp_typ e with
            | Some t -> Printf.bprintf buf "pub const %s: %s = %s;\n\n"
                          (rust_ident (string_of_id id)) (rust_typ loc t) (exp_rust e)
            | None -> err loc ("let without type: " ^ string_of_id id))
       | _ -> err loc "unsupported let pattern")
  | DEF_register (DEC_aux (DEC_reg (_, id, _), _)) ->
      bump "register";
      if not (List.mem (string_of_id id) [ "misa"; "cur_privilege" ]) then
        err loc ("register excluded: " ^ string_of_id id);
      Printf.bprintf buf "// register cut to enables snapshot: %s\n" (string_of_id id)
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
       | SD_unioncl _ | SD_enumcl _ | SD_end _ | SD_variant _ | SD_enum _ -> ()
       | SD_funcl (FCL_aux (FCL_funcl (id, _), _))
         when List.mem (string_of_id id) [ "currentlyEnabled"; "hartSupports" ] -> ()
       | SD_function (id, _)
         when List.mem (string_of_id id) [ "currentlyEnabled"; "hartSupports" ] -> ()
       | _ -> err loc ("scattered definition not in subset: " ^ what));
      Printf.bprintf buf "// scattered (not emitted): %s\n" what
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
           | FCL_aux (FCL_funcl (fid, Pat_aux (Pat_exp (_, body), _)), _) :: _ ->
               Some (string_of_id fid, Ast_util.string_of_exp body)
           | FCL_aux (FCL_funcl (fid, Pat_aux (Pat_when (_, _, body), _)), _) :: _ ->
               Some (string_of_id fid, Ast_util.string_of_exp body)
           | _ -> None)
      | _ -> None) ast.defs in
  let cut_ids = [ "currentlyEnabled"; "hartSupports"; "get_sew";
                  "in32BitMode"; "virtual_memory_supported"; "zicfiss_xSSE";
                  "validDoubleRegs"; "xlen"; "log2_xlen"; "xlen_bytes" ] in
  let rec fixpoint () =
    let changed = ref false in
    List.iter (fun (name, def_str) ->
      if not (Hashtbl.mem needs_enables name)
         && not (List.mem name primitives) then begin
        let hit id =
          (List.mem id cut_ids || Hashtbl.mem needs_enables id)
          && (try ignore (Str.search_forward
                     (Str.regexp ("\\b" ^ Str.quote id ^ "\\b")) def_str 0); true
              with Not_found -> false) in
        if List.exists hit (cut_ids @ List.map fst fundefs) then begin
          Hashtbl.replace needs_enables name (); changed := true
        end
      end) fundefs;
    if !changed then fixpoint () in
  fixpoint ();
  Hashtbl.remove needs_enables "decode_snapshot";
  Hashtbl.remove needs_enables "decode";
  Hashtbl.remove needs_enables "nova_enables";
  Hashtbl.iter (fun name () ->
    if String.starts_with ~prefix:"compute_" name then
      errors := ("compute entry must not need enables: " ^ name) :: !errors)
    needs_enables;
  List.iter (fun (DEF_aux (aux, _)) -> match aux with
    | DEF_val (VS_aux (VS_val_spec (TypSchm_aux (TypSchm_ts (quant, t), _), id, _), _)) ->
        Hashtbl.replace valspec_ty (string_of_id id) (quant, t)
    | _ -> ()) ast.defs;
  let buf = Buffer.create 8192 in
  Buffer.add_string buf
    "// Generated by sail-rust plugin from the Sail phased layer. Do not edit.\n\
     // Regenerate with tools/sail-rust/regen.sh; byte-identity is gated.\n\n\
     #[ratchet::cl_pure]
     #[allow(dead_code, non_snake_case, non_camel_case_types, non_upper_case_globals, unused_variables, unused_mut, unused_braces, unused_parens, unreachable_patterns, clippy::all)]\n\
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
     fn update_subrange_bits(v: u64, hi: i128, lo: i128, x: u8) -> u64 {\n\
     \x20   let mask = (((1u128.wrapping_shl((hi as u32).wrapping_add(1))).wrapping_sub(1))\n\
     \x20       ^ ((1u128.wrapping_shl(lo as u32)).wrapping_sub(1))) as u64;\n\
     \x20   (v & !mask) | ((x as u64).wrapping_shl(lo as u32))\n\
     }\n\
     #[allow(dead_code)]\n\
     fn getbyte(x: u64, i: i128) -> u8 {\n\
     \x20   ((x.wrapping_shr(((8i128).wrapping_mul(i)) as u32)) & 0xff) as u8\n\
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
