#!/bin/sh
# Regenerate src/isa/gen/phased.rs from the Sail phased layer.
# Discovery (env vars, all optional):
#   SAIL      sail binary            (default: sail from PATH)
#   DUNE      dune binary            (default: dune from PATH)
#   SAIL_MEMO_Z3_PATH  z3 memo cache (default: <repo>/sail/model/sail_smt_cache)
#   OUT       output .rs path        (default: <repo>/src/isa/gen/phased.rs)
# z3 must be on PATH for Sail typechecking. DUNE must be the opam
# switch providing Libsail (plugin links sail libraries); in
# practice PATH points at that switch's bin/ plus z3. Versions
# measured: Sail 0.20.3, dune 3.25.0, z3 4.14.1. Cost: minutes
# (cold memo cache + shared host measured 13m18s wall via
# check-regen.sh 2026-12-22; warm/idle substantially cheaper).
# Missing tools exit 2 naming the env var to set.
set -eu
REPO=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
SAIL=${SAIL:-sail}
DUNE=${DUNE:-dune}
missing=0
for tool in "$SAIL" "$DUNE" z3; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "regen: '$tool' not found" >&2
    missing=1
  fi
done
if [ "$missing" -ne 0 ]; then
  echo "regen: set SAIL/DUNE to the opam-switch binaries" >&2
  echo "  (switch providing Libsail) and put z3 on PATH; see" >&2
  echo "  tools/sail-rust/README.md 'Regenerate / gate'." >&2
  exit 2
fi
OUT=${OUT:-"$REPO/src/isa/gen/phased.rs"}
MEMO=${SAIL_MEMO_Z3_PATH:-"$REPO/sail/model/sail_smt_cache"}
ENTRIES=compute_int_alu_rr,compute_int_alu_ri,compute_lui_auipc,compute_int_alu_cm_mv,compute_branch,compute_jump_jal,compute_jump_jalr,compute_jump_cj,compute_jump_cjr,compute_lsu_int_load,compute_lsu_int_store,compute_lsu_float_load,compute_lsu_float_store,compute_lsu_atomic,compute_lsu_lr_sc,compute_csr,compute_system_fence,compute_system_fence_i,compute_system_priv,compute_trap_entry,compute_fpu_rr,compute_fpu_ri,compute_fpu_fma,compute_fpu_compare,compute_fpu_float_to_int,compute_fpu_int_to_float,compute_fpu_fli,compute_vec_compute,compute_vec_group,compute_vec_extract,compute_vec_load,vec_load_result,compute_vec_store,compute_vec_config,vec_uop_plan,compute_zcmp_stack,zcmp_stack_result,compute_zcmp_mv,compute_table_jump,table_jump_result,compute_pseudo_op,amo_result,load_result,fault_cause,decode_snapshot,decode,nova_enables
(cd "$REPO/tools/sail-rust/plugin" && "$DUNE" build sail_rust.cmxs)
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
(cd "$REPO/sail/model" && "$SAIL" \
  --strict-var --strict-bitvector --strict-exponentials \
  --config ../config/nova_rv64_v128_e64.json \
  --memo-z3-path "$MEMO" \
  --project riscv.sail_project --all-modules \
  --plugin "$REPO/tools/sail-rust/plugin/_build/default/sail_rust.cmxs" \
  --rust --rust-entry "$ENTRIES" -o "$TMP/phased")
# No rustfmt pass: rustfmt is pathological (minutes) on the huge
# dispatch/mapping functions in the P2 slice, and cl_pure rejects
# #[rustfmt::skip]. The backend output is the checked-in form;
# byte-identity is gated by check-regen.sh.
mkdir -p "$(dirname -- "$OUT")"
cp "$TMP/phased.rs" "$OUT"
echo "wrote $OUT"
