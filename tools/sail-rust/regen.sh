#!/bin/sh
# Regenerate src/isa/gen/phased.rs from the Sail phased layer.
# Discovery (env vars, all optional):
#   SAIL      sail binary            (default: sail from PATH)
#   DUNE      dune binary            (default: dune from PATH)
#   RUSTFMT   rustfmt binary         (default: rustfmt from PATH)
#   SAIL_MEMO_Z3_PATH  z3 memo cache (default: <repo>/sail/model/sail_smt_cache)
#   OUT       output .rs path        (default: <repo>/src/isa/gen/phased.rs)
# z3 must be on PATH for Sail typechecking.
set -eu
REPO=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
SAIL=${SAIL:-sail}
DUNE=${DUNE:-dune}
RUSTFMT=${RUSTFMT:-rustfmt}
OUT=${OUT:-"$REPO/src/isa/gen/phased.rs"}
MEMO=${SAIL_MEMO_Z3_PATH:-"$REPO/sail/model/sail_smt_cache"}
ENTRIES=compute_int_alu_rr,compute_int_alu_ri,compute_lui_auipc,compute_int_alu_cm_mv,compute_branch,compute_jump_jal,compute_jump_jalr,compute_jump_cj,compute_jump_cjr,decode_snapshot,decode,nova_enables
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
"$RUSTFMT" --edition 2021 "$TMP/phased.rs"
mkdir -p "$(dirname -- "$OUT")"
cp "$TMP/phased.rs" "$OUT"
echo "wrote $OUT"
